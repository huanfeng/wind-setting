//! RPC 客户端：通过 JSON-RPC over named pipe 与核心服务通信。
//!
//! 复用 wind-ipc 的协议类型，保持单一来源。
//! 采用按调用连接模式（连接→发一帧→读一帧→关闭），适合设置操作的低频场景。

use serde_json::{Value, json};
use std::io::{Read, Write};

use wind_ipc::rpc::{PROTOCOL_VERSION, Request, Response};

const MAX_FRAME: u32 = 16 * 1024 * 1024;

/// 管道/socket 后缀。优先级：WIND_PIPE_SUFFIX 环境变量 > 运行时模式。
fn endpoint_suffix() -> String {
    std::env::var("WIND_PIPE_SUFFIX").unwrap_or_else(|_| crate::mode::pipe_suffix().to_string())
}

/// 控制通道端点路径。与 wind-rpc 的 ctrl_endpoint 一致。
pub fn ctrl_endpoint() -> String {
    let suffix = endpoint_suffix();
    #[cfg(windows)]
    {
        // 末尾化，对齐 core wind-rpc::server::ctrl_endpoint
        // （release: wind_input_ctrl，dev: wind_input_ctrl_dev）。
        format!(r"\\.\pipe\wind_input_ctrl{suffix}")
    }
    #[cfg(unix)]
    {
        // unix 侧 core 用中间化 wind_input{suffix}_ctrl.sock，保持一致。
        let dir = unix_endpoint_dir();
        format!("{dir}/wind_input{suffix}_ctrl.sock")
    }
}

/// unix socket 所在目录，规则同 core `wind-rpc::server::unix_endpoint`：Linux 取 `XDG_RUNTIME_DIR`
/// （没有或为空回退 /tmp）；macOS 恒用 /tmp——服务由 launchd 拉起、拿不到用户 shell 里设的这个变量。
#[cfg(unix)]
fn unix_endpoint_dir() -> String {
    std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .filter(|d| !cfg!(target_os = "macos") && !d.is_empty())
        .unwrap_or_else(|| "/tmp".to_string())
}

/// 字节数的人读形态。上限类报错要让用户一眼看出差多少，`18874368 > 16777216` 做不到。
fn human_bytes(n: u64) -> String {
    const MB: f64 = (1024 * 1024) as f64;
    if n >= 1024 * 1024 {
        format!("{:.1} MB", n as f64 / MB)
    } else {
        format!("{n} 字节")
    }
}

/// 写一帧（4 字节大端长度 + JSON payload）。
///
/// ## 发送前就要拦，而不是发出去让对面读不下
///
/// 上限是双向的：这一侧 [`read_frame`] 认 [`MAX_FRAME`]，core 侧
/// `wind_ipc::rpc::MAX_MESSAGE_SIZE` 同值。但 core 的写侧**不检查长度**，会老实把超大
/// 响应推出来；从前这一侧的写也不检查。于是「自己发的东西太大」这件事，只能等对面
/// 读长度前缀时才发现，报出来的是**「读取失败: 帧长超限」——方向是反的**，用户与其说
/// 看到一条诊断，不如说看到一条误导（issue #101 那位用户看到的正是这句）。
///
/// 在这里拦，错误就落在「发送」上、并带上实际大小与上限，谁太大一目了然。这对**所有**
/// 走 `content` 的方法一次性生效，不必逐个方法去改传输方式。
///
/// ⚠️ 顺带封死一个静默截断：原先 `payload.len() as u32` 在 payload 超 4 GiB 时会**截断**
/// 成一个小数字，长度前缀与实际内容对不上，对面读出的是半截垃圾而非报错。检查放在转换
/// 之前，那条路就不存在了。
fn write_frame<W: Write>(w: &mut W, payload: &[u8]) -> std::io::Result<()> {
    if payload.len() > MAX_FRAME as usize {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            format!(
                "请求体 {} 超过单帧上限 {}（数据量太大，请分批或改用文件导入导出）",
                human_bytes(payload.len() as u64),
                human_bytes(MAX_FRAME as u64),
            ),
        ));
    }
    let len = payload.len() as u32;
    w.write_all(&len.to_be_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

/// 读一帧。
fn read_frame<R: Read>(r: &mut R) -> std::io::Result<Vec<u8>> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)?;
    let len = u32::from_be_bytes(len_buf);
    if len > MAX_FRAME {
        // 说清是**对面回来的**东西太大，且报出大小——与 `write_frame` 那条合起来，
        // 两个方向的超限从此各说各的，不会再互相冒充。
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!(
                "core 返回 {} 超过单帧上限 {}（结果太大，请改用文件导出或缩小范围）",
                human_bytes(len as u64),
                human_bytes(MAX_FRAME as u64),
            ),
        ));
    }
    let mut buf = vec![0u8; len as usize];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

/// 在一条已连接的流上完成一次请求-响应。
fn call_on_stream<S: Read + Write>(
    stream: &mut S,
    method: &str,
    params: &Value,
) -> Result<Value, String> {
    let req = Request {
        version: PROTOCOL_VERSION,
        id: 1,
        method: method.to_string(),
        params: params.clone(),
    };
    let payload = serde_json::to_vec(&req).map_err(|e| e.to_string())?;
    write_frame(stream, &payload).map_err(|e| format!("发送失败: {e}"))?;
    let resp_buf = read_frame(stream).map_err(|e| format!("读取失败: {e}"))?;
    let resp: Response = serde_json::from_slice(&resp_buf).map_err(|e| e.to_string())?;
    if let Some(err) = resp.error {
        return Err(err);
    }
    Ok(resp.result.unwrap_or(Value::Null))
}

/// 单次 RPC 的整体超时上限。命名管道 read_exact 本身无超时,core 无响应时会无限
/// 阻塞;该上限把最坏等待收敛到有限值,避免拖住 UI 线程与进程退出(见下方线程包装)。
///
/// ⚠️ 这只管**交互类**调用。批量方法走 [`BULK_TIMEOUT`],判据见 [`is_bulk_method`]。
const CALL_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// 批量方法的超时上限。
///
/// ## 为什么不能让它们共用 5 秒
///
/// 5 秒是按「设置页点一下、core 查个配置回来」定的,导入导出/备份还原却是 **O(词库条数)**
/// 的活:几十万条写 redb 远不止 5 秒。超时后客户端只是**放弃等待**,core 那边的工作线程
/// **照样跑到完成** —— 于是用户看到「core 无响应」以为失败了,重试一次,数据被导入两遍。
/// 「报失败其实成功」是这里最坏的形态,比单纯的慢危险得多。
///
/// 取 10 分钟:够覆盖百万级词库,又不至于在 core 真的死掉时把设置页永久挂住
/// (那种情况下用户还有关窗口这条路,而窗口关得掉正是因为 RPC 跑在工作线程上)。
const BULK_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(600);

/// 该方法是否属于「工作量随词库规模增长」的批量方法。
///
/// ★ 判据是**方法名前缀/整名白名单**,不是「参数里有没有大字符串」——后者会把
/// 一次误传的大 payload 也放行成长任务,而前者是按语义划的,读代码就能核对。
///
/// 只列真正 O(n) 的:导入导出要遍历全库,备份还原要打包整个用户目录,清空与批量转正
/// 要逐条改 redb。`*.list`/`*.listPaged` 等**有意不在内**:它们已经分页,若某天变慢了,
/// 该修的是分页而不是把超时调大。
fn is_bulk_method(method: &str) -> bool {
    matches!(
        method,
        "dict.export"
            | "dict.import"
            | "dict.previewImport"
            | "dict.clear"
            | "dict.encodeWords"
            // 导入为分库：解析整份文件、出码（纯词列表）后整写一个分库文件
            | "userDicts.importAs"
            // 短语组：整份解析预览 / 整写
            | "phraseGroups.import"
            | "phraseGroups.update"
            | "phraseGroups.preview"
            | "backup.create"
            | "backup.inspect"
            | "backup.restore"
            // 含一次完整备份
            | "backup.reset"
            | "phrase.import"
            // 词库统计：结果有缓存时毫秒级，但首次可能要先把词库编译成 wdat（大词库十几秒）
            | "dict.systemStats"
            | "phrase.export"
            | "quick.import"
            | "quick.export"
            | "commonChars.import"
            | "commonChars.export"
            | "scheme.exportPackage"
            | "scheme.importPackage"
            // 主题包：带图主题可达 64 MiB，解包 / 校验 / 打包都不是 5 秒档的活
            // （本机编辑器推包、链接导入都会碰上接近上限的包）。
            | "theme.previewPackage"
            | "theme.importPackage"
            | "theme.exportPackage"
            | "temp.promoteAll"
            | "temp.clear"
            | "freq.clear"
            // 补全学习数据的清空同样是 O(n) 改 redb：网址历史条数上限默认 200，但用户
            // 可以调到上万（快捷输入历史默认 1000、0 = 不限）。不进这张表就走 5 秒档，
            // 数据量大时会「报失败其实成功」。
            | "mailSuffix.clear"
            | "urlHistory.clear"
            | "quickHistory.clear"
    )
}

/// 主题预览渲染的超时上限。服务端一批最多等 20 秒（3 秒 + 每张未命中 1 秒，封顶），
/// 升级后首开全不命中时正好会顶到那里；5 秒档会让客户端先放弃、服务端照画，名额白占。
const RENDER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// 按方法取超时档。
/// `sync.command` 的超时：core 等同步进程连上最多 5 秒、等回执最多 30 秒（建库、重置远端走网络），
/// 客户端要比它长，否则会把已完成的重置报成失败、丢掉回执里的新密钥。
const SYNC_COMMAND_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(40);

fn timeout_for(method: &str) -> std::time::Duration {
    if method == "sync.command" {
        SYNC_COMMAND_TIMEOUT
    } else if is_bulk_method(method) {
        BULK_TIMEOUT
    } else if matches!(method, "theme.renderPreview" | "theme.renderPreviews") {
        RENDER_TIMEOUT
    } else {
        CALL_TIMEOUT
    }
}

/// 测试用互斥锁：`WIND_RPC_MOCK` 是**进程全局**环境变量,任何读写它的测试都必须先持有本锁。
///
/// 必须全 crate 共用一把。曾经 `state` 与 `theme_import` 各自定义了一个同名 static,
/// 两把锁互不相识却保护同一个变量 —— 一侧刚 `set_var`,另一侧测试结束时的 `remove_var`
/// 就把它抹掉,导致 `mock_disconnect_does_not_block` 随并行调度顺序间歇失败。
/// 新增涉及该变量的测试时,一律 `let _g = crate::rpc::ENV_LOCK.lock()...`,不要另建锁。
#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// 连不上 core 时错误文案的固定前缀。设置端据此区分「服务未连接」与其他失败
/// （见 `pages::memory`），改措辞要连同那边一起看。
pub const CONNECT_FAILED: &str = "连接 core 失败";

/// 连接核心并完成一次 RPC 调用。
pub fn call_core(method: &str, params: &Value) -> Result<Value, String> {
    call_core_within(method, params, timeout_for(method))
}

/// 同 [`call_core`]，但由调用方给超时。用于建窗前那类「拿不到就先用默认值」的调用：
/// core 管道在、却正忙（登录后冷加载词库）时，不该让窗口等满 5 秒才出来。
pub fn call_core_within(
    method: &str,
    params: &Value,
    timeout: std::time::Duration,
) -> Result<Value, String> {
    if std::env::var("WIND_RPC_MOCK").as_deref() == Ok("1") {
        return mock_result(method, params);
    }
    let endpoint = ctrl_endpoint();
    let t = std::time::Instant::now();
    // 在工作线程执行阻塞式管道 RPC,主调用侧带超时等待:命名管道读取无超时,core
    // 无响应会无限阻塞。超时后放弃该线程(其阻塞的 read 会随进程退出由 OS 回收),
    // 立即返回错误,从而 UI 不卡、退出不被拖住。设置操作低频,每次 spawn 开销可忽略。
    let (tx, rx) = std::sync::mpsc::channel();
    let method_owned = method.to_string();
    let params_owned = params.clone();
    std::thread::spawn(move || {
        let _ = tx.send(call_core_inner(&endpoint, &method_owned, &params_owned));
    });
    let result = match rx.recv_timeout(timeout) {
        Ok(r) => r,
        Err(_) => Err(format!("core 无响应(超过 {:?})", timeout)),
    };
    match &result {
        Ok(_) => tracing::debug!("rpc {} ok ({:?})", method, t.elapsed()),
        Err(e) => tracing::warn!("rpc {} err ({:?}): {}", method, t.elapsed(), e),
    }
    result
}

fn call_core_inner(endpoint: &str, method: &str, params: &Value) -> Result<Value, String> {
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let mut stream = UnixStream::connect(endpoint)
            .map_err(|e| format!("{CONNECT_FAILED} ({endpoint}): {e}"))?;
        call_on_stream(&mut stream, method, params)
    }
    #[cfg(windows)]
    {
        let mut stream = connect_pipe(endpoint, 100)
            .map_err(|e| format!("{CONNECT_FAILED} ({endpoint}): {e}"))?;
        call_on_stream(&mut stream, method, params)
    }
}

/// Windows 命名管道连接，对瞬态错误短重试。
#[cfg(windows)]
fn connect_pipe(endpoint: &str, max_attempts: u32) -> std::io::Result<std::fs::File> {
    let mut attempt = 0u32;
    loop {
        match std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(endpoint)
        {
            Ok(s) => return Ok(s),
            Err(e) => {
                let code = e.raw_os_error().unwrap_or(0);
                // 231 = ERROR_PIPE_BUSY：服务存在但繁忙，重试有意义。
                // 2/3 = 管道/路径不存在：服务未启动，立即失败，勿重试浪费 2s。
                if code == 231 && attempt < max_attempts {
                    attempt += 1;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                } else {
                    return Err(e);
                }
            }
        }
    }
}

/// 是否处于离线 mock 模式。
pub fn is_mock() -> bool {
    std::env::var("WIND_RPC_MOCK").as_deref() == Ok("1")
}

// ─────────────────── 事件订阅（core → 设置端单向推送） ───────────────────
//
// 控制通道是请求-响应的，只能"问"，问不到 core 自发的状态变更（用户用快捷键/托盘
// 切了方案等）。core 另起了一条单向事件管道，这里订阅它，让界面能跟着变。

/// 断线后的重连间隔。core 未启动时会一直按此节奏重试，单次成本仅一次 open 失败。
const EVENTS_RECONNECT_DELAY: std::time::Duration = std::time::Duration::from_secs(3);

/// 事件通道端点。**命名规则与 [`ctrl_endpoint`] 不一致**：core 侧 ctrl 是末尾化
/// （`wind_input_ctrl{suffix}`），events 是中间化（`wind_input{suffix}_events`）——
/// 见 wind-rpc/src/server.rs 的 `ctrl_endpoint` / `events_endpoint`。
///
/// 这里手抄格式而非直接调 core 的函数：wind-rpc 只是 dev-dependency（运行时依赖
/// 刻意只保留轻量的 wind-ipc，见 Cargo.toml）。抄错的后果是静默连不上——事件永远
/// 收不到，而不是报错，故由 [`tests::events_endpoint_matches_core`] 对账兜住。
pub fn events_endpoint() -> String {
    let suffix = endpoint_suffix();
    #[cfg(windows)]
    {
        format!(r"\\.\pipe\wind_input{suffix}_events")
    }
    #[cfg(unix)]
    {
        let dir = unix_endpoint_dir();
        format!("{dir}/wind_input{suffix}_events.sock")
    }
}

/// core 广播的一条事件（线路格式 `{event, data}`，帧编码与控制通道同为
/// 4 字节大端长度 + JSON，故可复用 [`read_frame`]）。
#[derive(Debug, Clone)]
pub struct CoreEvent {
    pub event: String,
    pub data: Value,
}

/// 打开事件流。Windows 侧 core 用的是单向管道（`PIPE_ACCESS_OUTBOUND`），
/// **必须只读打开**——带上 write 权限会被拒（不同于双向的 ctrl 通道）。
#[cfg(windows)]
fn open_events_stream(endpoint: &str) -> std::io::Result<std::fs::File> {
    std::fs::OpenOptions::new().read(true).open(endpoint)
}

#[cfg(unix)]
fn open_events_stream(endpoint: &str) -> std::io::Result<std::os::unix::net::UnixStream> {
    std::os::unix::net::UnixStream::connect(endpoint)
}

/// 解析一帧事件载荷（已剥去长度前缀的 JSON）。`event` 缺失即视为不可解析。
/// 抽成纯函数供 [`tests::parse_event_frame_matches_core_encoding`] 与 core 的
/// `EventMessage` 序列化对账。
fn parse_event_frame(payload: &[u8]) -> Option<CoreEvent> {
    let v: Value = serde_json::from_slice(payload).ok()?;
    let event = v.get("event")?.as_str()?.to_string();
    Some(CoreEvent {
        event,
        data: v.get("data").cloned().unwrap_or(Value::Null),
    })
}

/// 阻塞订阅 core 事件，每收到一条调一次 `on_event`；断线自动重连，**永不返回**。
/// 调用方应在专用后台线程里跑它。mock 模式无 core 可连，直接返回。
pub fn listen_events(mut on_event: impl FnMut(CoreEvent)) {
    if is_mock() {
        return;
    }
    let endpoint = events_endpoint();
    loop {
        match open_events_stream(&endpoint) {
            Ok(mut stream) => {
                tracing::info!("已订阅 core 事件通道 {}", endpoint);
                // 读出错即 core 退出或管道关闭，跳出由外层重连。
                while let Ok(frame) = read_frame(&mut stream) {
                    match parse_event_frame(&frame) {
                        Some(ev) => on_event(ev),
                        None => tracing::warn!("事件帧无法解析，已跳过"),
                    }
                }
                tracing::info!("core 事件通道已断开，{EVENTS_RECONNECT_DELAY:?} 后重连");
            }
            // core 未启动是常态（设置界面可独立打开），故只记 debug。
            Err(e) => tracing::debug!("事件通道连接失败({e})，稍后重试"),
        }
        std::thread::sleep(EVENTS_RECONNECT_DELAY);
    }
}

// 测试模块后仍有 mock_reply 等离线实现；局部豁免 toolchain 新增的风格 lint。
#[allow(clippy::items_after_test_module)]
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrase_group_bulk_methods_use_long_timeout() {
        for m in [
            "phraseGroups.import",
            "phraseGroups.update",
            "phraseGroups.preview",
        ] {
            assert_eq!(timeout_for(m), BULK_TIMEOUT, "{m}");
        }
        assert_eq!(timeout_for("phraseGroups.list"), CALL_TIMEOUT);
    }

    #[test]
    fn sync_command_outlasts_core_link_wait_and_command_timeout() {
        // core 等同步进程连上最多 5 秒、等命令回执最多 30 秒；客户端先超时会把已完成的重置报成失败、丢掉新密钥。
        assert!(timeout_for("sync.command") > std::time::Duration::from_secs(35));
        assert_eq!(timeout_for("sync.status"), CALL_TIMEOUT, "其余 sync.* 不变");
    }

    /// ★★ 超限的请求要在**写出任何字节之前**被拒。
    ///
    /// 若先写长度前缀再发现超限，管道里就留下 4 字节垃圾，后续帧全部错位——那是比
    /// 「数据太大」难查得多的一类故障。断言 sink 为空，锁的就是这个顺序。
    ///
    /// 另一半是**报错方向**：从前这一侧的写不检查，超大请求发出去、由对面读长度前缀时
    /// 才拒，用户看到的是「读取失败: 帧长超限」——自己发的东西太大，报得像对方的问题
    /// （issue #101 那位用户看到的正是这句）。
    #[test]
    fn oversized_request_is_rejected_before_writing_anything() {
        let mut sink: Vec<u8> = Vec::new();
        let err = write_frame(&mut sink, &vec![b'x'; 20 * 1024 * 1024]).unwrap_err();
        assert!(sink.is_empty(), "★ 拒绝必须发生在写出任何字节之前");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        let msg = err.to_string();
        assert!(msg.contains("请求体"), "要说清是发送方向：{msg}");
        assert!(
            msg.contains("20.0 MB") && msg.contains("16.0 MB"),
            "要报出实际大小与上限：{msg}"
        );

        // 边界：恰好等于上限放行，+1 拒绝
        let mut sink: Vec<u8> = Vec::new();
        assert!(write_frame(&mut sink, &vec![0u8; MAX_FRAME as usize]).is_ok());
        assert_eq!(sink.len(), 4 + MAX_FRAME as usize);
        assert!(write_frame(&mut Vec::new(), &vec![0u8; MAX_FRAME as usize + 1]).is_err());
    }

    /// 两个方向的超限各说各的，不互相冒充。
    ///
    /// 读侧只需 4 字节长度前缀就能判——**不必真造一个超大响应**，也正因如此，从前那句
    /// 「帧长超限」看不出说的是哪一头。
    #[test]
    fn oversized_response_reports_the_other_direction() {
        let mut frame = (MAX_FRAME + 1).to_be_bytes().to_vec();
        frame.extend_from_slice("（后面的内容根本读不到）".as_bytes());
        let err = read_frame(&mut std::io::Cursor::new(frame)).unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("core 返回"), "要说清是接收方向：{msg}");
        assert!(
            !msg.contains("请求体"),
            "★ 不能与发送方向的措辞混用，否则又回到分不清谁太大的老样子：{msg}"
        );

        // 正常帧照常读回
        let body = b"{\"ok\":true}";
        let mut ok = (body.len() as u32).to_be_bytes().to_vec();
        ok.extend_from_slice(body);
        assert_eq!(
            read_frame(&mut std::io::Cursor::new(ok)).unwrap(),
            body.to_vec()
        );
    }

    /// 人读字节数：上限类报错要让人一眼看出差多少。
    #[test]
    fn human_bytes_switches_unit_at_one_mb() {
        assert_eq!(human_bytes(0), "0 字节");
        assert_eq!(human_bytes(999), "999 字节");
        assert_eq!(human_bytes(1024 * 1024), "1.0 MB");
        assert_eq!(human_bytes(16 * 1024 * 1024), "16.0 MB");
    }

    // 测试遮蔽：旧用例只传 method；转调真实双参实现。
    fn mock_reply(method: &str) -> Value {
        super::mock_reply(method, &json!({}))
    }

    /// 带 params 的 mock 取值（部分应答按请求内容分形，见 `mock_wants_long_info`）。
    fn mock_reply_with(method: &str, params: &Value) -> Value {
        super::mock_reply(method, params)
    }

    #[test]
    fn mock_sync_status_reports_circle_state() {
        let v = mock_reply("sync.status");
        assert_eq!(
            (v["key_state"].as_str(), v["circle"].as_str()),
            (Some("locked"), Some("ab12cd"))
        );
    }

    /// 互传的假数据形状同服务与同步进程：界面解析得出，截图有东西可看。
    #[test]
    fn mock_transfers_parse_as_service_and_record_shapes() {
        use crate::pages::sync::transfer::{parse_live, parse_records, parse_send_peers};
        let live = parse_live(&mock_reply("sync.status"));
        if !wind_sync_ipc::ANY_FILE {
            assert!(live.is_none(), "开关关时状态里没有传输列表");
            return;
        }
        let live = live.expect("有传输列表");
        assert_eq!(live.len(), 3);
        assert!(
            live.iter()
                .any(|l| l.id == MOCK_TRANSFER_PENDING && l.risky)
        );
        let recs = parse_records(&mock_reply_with(
            "sync.command",
            &json!({ "op": "transfer_list" }),
        ));
        assert_eq!(recs.len(), 4);
        let peers = parse_send_peers(&mock_reply_with(
            "sync.command",
            &json!({ "op": "clip_peers" }),
        ));
        assert_eq!(peers[0].0, "laptop-2x9k-1a2b", "发送用实例号");
        assert_eq!(peers.len(), 4);
        assert!(!peers[1].2.files && peers[1].2.text);
        assert!(!peers[3].2.compat, "mock 带一台版本不兼容的");
    }

    #[test]
    fn mock_sync_status_has_usage() {
        let v = mock_reply("sync.status");
        let u = &v["usage"];
        assert!(u["total"].as_u64().unwrap() > u["blobs"].as_u64().unwrap());
        assert!(u["devices"].as_array().unwrap().len() >= 2);
        assert!(u["provider"]["available"].as_u64().is_some());
    }

    #[test]
    fn test_ctrl_endpoint_format() {
        let ep = ctrl_endpoint();
        assert!(ep.contains("wind_input"));
        assert!(ep.contains("_ctrl"));
    }

    /// 守护：事件帧的解析必须与 core 实际发出的 `EventMessage` 序列化结果对得上。
    /// 用 core 自己的类型构造输入（wind-ipc 是硬依赖），字段改名会在此处失败，
    /// 而不是等到运行时表现为"事件收得到但内容全空"。
    #[test]
    fn parse_event_frame_matches_core_encoding() {
        let msg = wind_ipc::rpc::EventMessage {
            event: "schema.activeChanged".to_string(),
            data: json!({ "id": "wubi86" }),
        };
        let payload = serde_json::to_vec(&msg).expect("EventMessage 可序列化");
        let ev = super::parse_event_frame(&payload).expect("应能解析 core 的事件帧");
        assert_eq!(ev.event, "schema.activeChanged");
        assert_eq!(ev.data.get("id").and_then(|v| v.as_str()), Some("wubi86"));

        // 非 JSON / 缺 event 字段：跳过而不是 panic。
        assert!(super::parse_event_frame(b"not json").is_none());
        assert!(super::parse_event_frame(br#"{"data":{}}"#).is_none());
    }

    /// 守护：事件端点必须与 core 的 `wind_rpc::events_endpoint` 逐字一致。
    ///
    /// 抄错不会报错，只会静默收不到任何事件——「当前方案」之类的显示就悄悄退回
    /// 打开那一刻的快照，且看起来一切正常。这种失败模式必须由测试兜住。
    /// 主代码不能直接调该函数（wind-rpc 是 dev-dependency），故用对账代替复用。
    #[test]
    fn events_endpoint_matches_core() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 覆盖 release（空后缀）与 dev 两种变体。
        for suffix in ["", "_dev"] {
            unsafe { std::env::set_var("WIND_PIPE_SUFFIX", suffix) };
            assert_eq!(
                super::events_endpoint(),
                wind_rpc::events_endpoint(suffix),
                "事件端点与 core 漂移(suffix={suffix:?})"
            );
        }
        unsafe { std::env::remove_var("WIND_PIPE_SUFFIX") };
    }

    /// mockdata 中刻意偏离 core 系统预置的值（配套 [`mock_config_matches_core_system_preset`]）。
    ///
    /// `schema.available` 必须与 mock 的 `schema.list` 自洽（那里给的是 wubi86 / wubi98 /
    /// wubi_mixed / pinyin_simp 这套演示方案），不能取真实预置的 wubi86_pinyin——
    /// 否则 mock 模式的方案下拉会列出一个 `schema.list` 里不存在的 id。
    const CURATED_MOCK_VALUES: &[&str] = &["schema.available"];

    /// 把 JSON 摊平成「点分路径 → 叶子值」（规则同 core 的 collect_leaf_keys：
    /// 非空对象下钻，数组与空对象作叶子）。
    fn json_leaves(prefix: &str, v: &Value, out: &mut std::collections::BTreeMap<String, Value>) {
        match v {
            Value::Object(m) if !m.is_empty() => {
                for (k, sub) in m {
                    let child = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    json_leaves(&child, sub, out);
                }
            }
            _ => {
                out.insert(prefix.to_string(), v.clone());
            }
        }
    }

    /// 守护：`mockdata/config.json` 必须等于 core 的系统预置（L1 代码默认 ⊕ data/config.toml），
    /// 即全新安装下 `config.get` 的真实返回值；仅 [`CURATED_MOCK_VALUES`] 中的键可以不同。
    ///
    /// mockdata 是 core `Config` 的**手抄镜像**，此前无任何对账，已烂到：缺 45 键、
    /// 残留 6 个 core 已删除的孤儿键（`input.code_commit.*` 在 6 域重命名时就迁走了、
    /// `schema.pinyin.candidate_order` 已下线），另有 7 处值停留在 L1 而非成品的 L1⊕L2。
    /// 后果是 mock 模式下的设置页与真实运行时不是同一个东西，拿它验 UI 会得出错误结论。
    ///
    /// 失败时请重新生成 mockdata，而不是逐个手改。
    #[test]
    fn mock_config_matches_core_system_preset() {
        let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../WindInput/data");
        let preset =
            wind_config::Config::system_preset_value(Some(&data)).expect("读取 core 系统预置失败");
        let cfg: wind_config::Config = preset.try_into().expect("系统预置反序列化为 Config 失败");
        let expect = serde_json::to_value(&cfg).expect("Config 序列化失败");
        let mock: Value = serde_json::from_str(MOCK_CONFIG).expect("mockdata JSON 解析失败");

        let (mut e, mut m) = (Default::default(), Default::default());
        json_leaves("", &expect, &mut e);
        json_leaves("", &mock, &mut m);
        assert!(!e.is_empty(), "core 预置为空，对账无意义");

        let mut problems = Vec::new();
        for (key, want) in &e {
            match m.get(key) {
                None => problems.push(format!("mockdata 缺键: {key}")),
                Some(got) if got != want && !CURATED_MOCK_VALUES.contains(&key.as_str()) => {
                    problems.push(format!("{key}: mock={got} core={want}"));
                }
                _ => {}
            }
        }
        for key in m.keys().filter(|k| !e.contains_key(*k)) {
            problems.push(format!("mockdata 多余键（core 已无此键）: {key}"));
        }
        assert!(
            problems.is_empty(),
            "mockdata/config.json 与 core 系统预置漂移 {} 处，请重新生成：\n\
             cargo test regenerate_mock_config -- --ignored\n{}",
            problems.len(),
            problems.join("\n")
        );
    }

    /// 重新生成 `mockdata/config.json`（**非自动运行**，需显式 `-- --ignored`）。
    ///
    /// 上面的守护测试要求「重新生成而不是逐个手改」，此前却没有生成入口，只能照着
    /// 报错逐条补——正是它要防的手抄漂移。core 改了配置默认值后跑：
    /// `cargo test regenerate_mock_config -- --ignored`
    ///
    /// [`CURATED_MOCK_VALUES`] 中的键沿用旧 mock 的值：它们**有意**偏离 core 预置，
    /// 直接覆盖会把那份策展改掉（`curated_mock_values_still_differ` 会当场发现）。
    ///
    /// 缩进用 1 空格而非 `to_string_pretty` 的 2 空格，与检入格式一致——否则一次
    /// 再生成会把 300 余行全部重排，真正的改动淹没在噪声里。
    #[test]
    #[ignore = "写文件的维护工具，按需显式运行"]
    fn regenerate_mock_config() {
        use serde::Serialize;

        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
        let preset =
            wind_config::Config::system_preset_value(Some(&root.join("../WindInput/data")))
                .expect("读取 core 系统预置失败");
        let cfg: wind_config::Config = preset.try_into().expect("系统预置反序列化为 Config 失败");
        let mut fresh = serde_json::to_value(&cfg).expect("Config 序列化失败");

        let old: Value = serde_json::from_str(MOCK_CONFIG).expect("旧 mockdata 解析失败");
        for key in CURATED_MOCK_VALUES {
            let ptr = format!("/{}", key.replace('.', "/"));
            let want = old.pointer(&ptr).expect("策展键不在旧 mockdata 中").clone();
            *fresh.pointer_mut(&ptr).expect("策展键不在 core 配置中") = want;
        }

        let mut buf = Vec::new();
        let fmt = serde_json::ser::PrettyFormatter::with_indent(b" ");
        let mut ser = serde_json::Serializer::with_formatter(&mut buf, fmt);
        fresh.serialize(&mut ser).expect("序列化失败");
        buf.push(b'\n'); // 与检入格式一致（EOF 换行）

        let path = root.join("src/mockdata/config.json");
        std::fs::write(&path, buf).expect("写入 mockdata 失败");
        println!("已重新生成 {}", path.display());
    }

    /// 守护：策展名单不能腐烂——列进去的键必须真的与预置不同，否则说明它已可回归自动对账。
    #[test]
    fn curated_mock_values_still_differ() {
        let data = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../WindInput/data");
        let preset = wind_config::Config::system_preset_value(Some(&data)).expect("读取预置失败");
        let cfg: wind_config::Config = preset.try_into().expect("反序列化失败");
        let expect = serde_json::to_value(&cfg).expect("序列化失败");
        let mock: Value = serde_json::from_str(MOCK_CONFIG).expect("解析失败");

        let (mut e, mut m) = (Default::default(), Default::default());
        json_leaves("", &expect, &mut e);
        json_leaves("", &mock, &mut m);
        for key in CURATED_MOCK_VALUES {
            assert!(e.contains_key(*key), "策展键已不在 core 配置中: {key}");
            assert_ne!(
                m.get(*key),
                e.get(*key),
                "{key} 现在与 core 预置相同，请从 CURATED_MOCK_VALUES 移除"
            );
        }
    }

    /// mock 的 `config.getDefaults` 必须给出可用的 Config（此前返回空对象，
    /// 导致 mock 模式下「恢复默认」静默无效）。
    #[test]
    fn mock_get_defaults_returns_config_shape() {
        let d = mock_reply("config.getDefaults");
        assert!(d.is_object(), "getDefaults 应返回对象");
        assert!(
            d.get("schema").and_then(|s| s.get("active")).is_some(),
            "getDefaults 应是 Config 形状（含 schema.active），实际: {d}"
        );
    }

    /// 模板预览的 mock 与真实 core 同形（字段齐全、problems 用模板偏移、气泡无选中态），
    /// 离线截图里预览行与「插入颜色」才走得通。
    #[test]
    fn mock_preview_template_has_core_shape() {
        let r = mock_reply_with(
            "appearance.previewTemplate",
            &json!({"template": "$[nope]{x} ${code}", "scene": "comment", "swatches": ["error"]}),
        );
        for k in [
            "candidate",
            "sample",
            "samples",
            "text",
            "fg",
            "bg",
            "runs",
            "selected",
            "problems",
            "swatches",
        ] {
            assert!(r.get(k).is_some(), "缺 {k}：{r}");
        }
        assert_eq!(r["swatches"]["error"], json!([217, 48, 37, 255]));
        let p = &r["problems"][0];
        assert_eq!(
            (p["start"].as_u64(), p["end"].as_u64()),
            (Some(2), Some(6)),
            "模板偏移"
        );
        let t = mock_reply_with(
            "appearance.previewTemplate",
            &json!({"template": "x", "scene": "content", "swatches": ["error"]}),
        );
        assert_eq!(t["selected"], Value::Null, "气泡没有选中态");
        assert_eq!(
            t["swatches"]["error"],
            json!([242, 139, 130, 255]),
            "气泡取 tooltip_ 色"
        );
    }

    /// 守护：统计样例必须能被页面的数据层按 core 契约解析。
    ///
    /// mock 与 `data::DailyItem`/`Summary` 的字段名（core 的压缩缩写）一旦对不上，
    /// 表现是「离线模式统计页全零」——静默且容易误判成"功能没做"，故在此锁死。
    #[test]
    fn mock_stats_parses_as_page_data() {
        use crate::pages::stats::data::{DailyItem, Summary};

        let daily = super::mock_reply(
            "stats.daily",
            &json!({ "from": "2026-01-01", "to": "2026-01-31" }),
        );
        let days: Vec<DailyItem> = serde_json::from_value(daily).expect("daily 应能解析");
        assert_eq!(days.len(), 31, "区间内每天都要有一条（含零值日）");
        assert!(days.iter().any(|d| d.total > 0), "样例不应全是空白日");
        assert!(
            days.iter().any(|d| d.total == 0),
            "样例应含空白日，否则热力图色阶 0 档无从核对"
        );
        // 时段分布必须与当日总量自洽，否则「占今日 x%」会算出 >100%。
        for d in days.iter().filter(|d| d.total > 0) {
            assert_eq!(
                d.hours.iter().sum::<u32>(),
                d.total,
                "{} 的时段分布之和应等于总字数",
                d.date
            );
            assert!(!d.by_schema.is_empty(), "{} 应有方案分项", d.date);
        }

        let summary: Summary =
            serde_json::from_value(super::mock_reply("stats.summary", &json!({})))
                .expect("summary 应能解析");
        assert!(summary.total_chars > 0);
        assert!(summary.active_days > 0);
        assert!(
            summary.avg_code_len > 0.0 && summary.first_select_rate > 0.0,
            "码长/首选率应非零，否则详情区整块隐藏"
        );
    }

    /// 守护：mock 的设备列表非空，且按设备取的 summary 与全部设备不同（离屏截图靠它看出切换）。
    #[test]
    fn mock_stats_devices_differ_per_device() {
        let devs = super::mock_reply("stats.devices", &json!({}));
        assert!(!devs.as_array().unwrap().is_empty());
        let total = |dev: Value| {
            super::mock_reply("stats.summary", &json!({ "device": dev }))["total_chars"].as_u64()
        };
        assert_ne!(total(json!("all")), total(json!("mac-2m9q")));
    }

    #[test]
    fn test_mock_reply_shapes() {
        // 确保 mock 返回合理的 JSON 结构
        let status = mock_reply("system.status");
        assert!(status.get("running").is_some());

        let config = mock_reply("config.get");
        assert!(config.is_object());

        let list = mock_reply("schema.list");
        assert!(list.is_array());

        let paged = mock_reply("dict.listPaged");
        assert!(paged.get("items").is_some());
        assert!(paged.get("total").is_some());
    }

    #[test]
    fn mock_phrase_list_has_is_system() {
        let list = mock_reply("phrase.list");
        let arr = list.as_array().unwrap();
        assert!(arr.iter().any(|p| p.get("isSystem") == Some(&json!(true))));
        assert!(arr.iter().any(|p| p.get("isSystem") == Some(&json!(false))));
    }

    /// mock 的配置片段导入形状须与 core 契约一致：previewPatch 每条含 key/next
    /// （current 可缺席=未设置，合法条目无 error）；applyPatch 含 ok/applied/needsRestart。
    #[test]
    fn mock_config_patch_shapes() {
        let p = mock_reply("config.previewPatch");
        assert_eq!(p.get("ok"), Some(&json!(true)));
        let entries = p
            .get("entries")
            .and_then(|v| v.as_array())
            .expect("entries 数组");
        assert!(!entries.is_empty());
        assert!(
            entries
                .iter()
                .all(|e| e.get("key").is_some() && e.get("next").is_some())
        );
        assert!(
            entries.iter().all(|e| e.get("error").is_none()),
            "合法条目不带 error"
        );

        // Map 键的条目行：key = 父键、mapEntry = 条目名（条目名不并进点分键）。
        let map_row = entries
            .iter()
            .find(|e| e.get("key") == Some(&json!("keys.key_actions")))
            .expect("样例应含一条 Map 条目");
        assert_eq!(map_row.get("mapEntry"), Some(&json!("backtick")));

        let a = mock_reply("config.applyPatch");
        assert_eq!(a.get("ok"), Some(&json!(true)));
        assert!(a.get("applied").and_then(|v| v.as_u64()).is_some());
        assert!(a.get("needsRestart").and_then(|v| v.as_bool()).is_some());
        // written = 落盘后的最终键值；Map 父键带合并后的整表（不止片段里那一条）。
        let written = a
            .get("written")
            .and_then(|v| v.as_array())
            .expect("written 数组");
        assert!(
            written
                .iter()
                .all(|w| w.get("key").is_some() && w.get("value").is_some())
        );
        let map_written = written
            .iter()
            .find(|w| w.get("key") == Some(&json!("keys.key_actions")))
            .and_then(|w| w.get("value"))
            .and_then(|v| v.as_object())
            .expect("Map 父键的 written 值应是整表");
        assert!(
            map_written.len() > 1,
            "Map 父键必须带合并后的整表（含片段未提及的既有条目），实际: {map_written:?}"
        );
    }

    /// 说明元信息（§2.3）的 mock 形状，三件事：
    ///
    /// ① **有说明 / 无说明两形都在**——信封样例带说明，纯方案包（`scheme.previewImport`）
    ///    不带，后者是「区块整块不占位」那条路离线唯一能走到的样例；
    /// ② 同一个信封响应里，**包级说明与 `configPatch.info` 取值不同**——写成同源的话，
    ///    UI 把两级合并、或某一处串了源，离线怎么点都看不出来；
    /// ③ 文本带 `mock_long_info` 记号时说明撑到 core 限额上限（title 200 /
    ///    description 4000 字符），供显示封顶的离线核对。样例说明都是两三行的短文本，
    ///    光靠它们测不出封顶有没有生效。
    #[test]
    fn mock_package_info_shapes() {
        let s = |v: &Value, p: &str| {
            v.pointer(p)
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string()
        };

        // 片段：previewPatch 带 info。
        let p = mock_reply("config.previewPatch");
        assert!(!s(&p, "/info/title").is_empty());
        assert!(!s(&p, "/info/description").is_empty());

        // 纯方案包：无说明形（顶层两字段都缺席）。
        let zip = mock_reply("scheme.previewImport");
        assert!(zip.get("title").is_none() && zip.get("description").is_none());

        // 信封：两级都在，且四个值互不相同。
        let env = super::mock_result(
            "scheme.previewImportText",
            &json!({ "text": "kind = \"schema_text\"" }),
        )
        .expect("信封应预览成功");
        let vals = [
            s(&env, "/title"),
            s(&env, "/description"),
            s(&env, "/configPatch/info/title"),
            s(&env, "/configPatch/info/description"),
        ];
        assert!(
            vals.iter().all(|v| !v.is_empty()),
            "两级说明都要给: {vals:?}"
        );
        for (i, a) in vals.iter().enumerate() {
            for b in &vals[i + 1..] {
                assert_ne!(a, b, "两级说明取值必须互不相同，否则测不出串源");
            }
        }

        // 限额上限形：记号在片段文本里，两法都要认。
        let long = mock_reply_with(
            "config.previewPatch",
            &json!({ "text": "# mock_long_info\n" }),
        );
        assert_eq!(s(&long, "/info/title").chars().count(), 200);
        assert_eq!(s(&long, "/info/description").chars().count(), 4000);
        let long_env = mock_reply_with(
            "scheme.previewImportText",
            &json!({ "text": "kind = \"schema_text\"\n# mock_long_info\n" }),
        );
        assert_eq!(s(&long_env, "/description").chars().count(), 4000);
        assert_eq!(
            s(&long_env, "/configPatch/info/description")
                .chars()
                .count(),
            4000
        );
    }

    /// 文本信封两法：内容是信封才成功，否则回 `not_schema_text:` 前缀的错误——
    /// 统一导入通路靠这个前缀回落片段管线，mock 只 Ok 的话离线走不到片段那一支。
    #[test]
    fn mock_schema_text_envelope_detection() {
        let envelope = "[package]\nformat_version = 2\nkind = \"schema_text\"\n";
        let fragment = "[ui.candidate]\nper_page = 9\n";

        let err = super::mock_result("scheme.previewImportText", &json!({ "text": fragment }))
            .expect_err("片段不是信封");
        assert!(
            err.starts_with(crate::pages::config_import::NOT_SCHEMA_TEXT_PREFIX),
            "回落判据是前缀，实际: {err}"
        );

        let v = super::mock_result("scheme.previewImportText", &json!({ "text": envelope }))
            .expect("信封应预览成功");
        assert!(v.get("willAdd").is_some(), "形状须与 previewImport 一致");
        assert!(
            v.pointer("/configPatch/entries")
                .and_then(|e| e.as_array())
                .is_some_and(|a| !a.is_empty()),
            "样例信封应带 configPatch，否则离线核对不到「将修改的配置」区块"
        );

        let imported = super::mock_result("scheme.importText", &json!({ "text": envelope }))
            .expect("信封应导入成功");
        assert!(imported.get("imported").is_some());
        // 单引号写法同样算信封（生成端可自选 TOML 引法）。
        assert!(super::mock_is_schema_text("kind = 'schema_text'"));
    }

    #[test]
    fn mock_shadow_add_rule_ok() {
        assert_eq!(mock_reply("shadow.addRule").get("ok"), Some(&json!(true)));
    }

    #[test]
    fn mock_phrase_system_and_user() {
        let sys = mock_reply("phrase.listSystem");
        assert!(
            sys.as_array()
                .unwrap()
                .iter()
                .all(|p| p.get("isSystem") == Some(&json!(true)))
        );
        let usr = mock_reply("phrase.listUser");
        assert!(usr.get("items").is_some() && usr.get("total").is_some());
        assert_eq!(usr.get("total"), Some(&json!(2)));
        assert!(usr.get("items").unwrap().is_array());
    }

    #[test]
    fn mock_phrase_reset_system() {
        let reset = mock_reply("phrase.resetSystem");
        assert_eq!(reset.get("ok"), Some(&json!(true)));
        assert_eq!(reset.get("changed"), Some(&json!(0)));
    }

    #[test]
    fn mock_phrase_export_import() {
        assert!(mock_reply("phrase.export").get("content").is_some());
        assert_eq!(mock_reply("phrase.import").get("imported"), Some(&json!(0)));
    }

    #[test]
    fn mock_theme_preview_import_and_get_text() {
        let preview = mock_reply("theme.preview");
        assert_eq!(preview.get("display_name"), Some(&json!("测试主题")));
        assert_eq!(preview.get("slug"), Some(&json!("test-theme")));

        let imported = mock_reply("theme.importFromText");
        assert_eq!(imported.get("ok"), Some(&json!(true)));
        assert_eq!(imported.get("slug"), Some(&json!("test-theme")));

        let text = mock_reply("theme.getText");
        assert_eq!(text.get("slug"), Some(&json!("default")));
        assert!(
            text.get("toml")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .contains("[meta]")
        );
    }

    /// 守护：mock `theme.accent` 对 mock `theme.list` 的每个主题都有专属回包（换主题时离线也
    /// 能看到变色），缺省 name 时与 mock `theme.list` 首项（即 mock config 的当前主题）一致；
    /// 两档字段齐全，形状同 core `ThemeAccent`。
    #[test]
    fn mock_theme_accent_covers_mock_theme_list() {
        let list = mock_reply("theme.list");
        let ids: Vec<&str> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        for id in &ids {
            let v = mock_reply_with("theme.accent", &json!({ "name": id }));
            assert_eq!(v["themeId"].as_str(), Some(*id), "{v}");
            for band in ["light", "dark"] {
                for key in ["accent", "accentText"] {
                    assert!(v[band][key].as_str().is_some(), "{id}.{band}.{key}: {v}");
                }
            }
        }
        assert_eq!(
            mock_reply("theme.accent")["themeId"].as_str(),
            Some(ids[0]),
            "缺省 name 应取当前主题"
        );
    }

    #[test]
    fn mock_get_config_codetable_has_dictionaries() {
        // 码表方案返回带 dictionaries 数组，含主库 + 附加库。
        let cfg = super::mock_reply("schema.getConfig", &json!({ "id": "wubi86" }));
        let dicts = cfg
            .get("dictionaries")
            .and_then(|v| v.as_array())
            .expect("dictionaries 数组");
        assert!(
            dicts.iter().any(|d| d.get("default") == Some(&json!(true))),
            "含主库"
        );
        assert!(
            dicts
                .iter()
                .any(|d| d.get("id") == Some(&json!("wubi86_extra"))),
            "含扩展词库附加库"
        );
    }

    #[test]
    fn mock_get_config_shuangpin_unchanged() {
        // 双拼方案仍返回布局配置、无 dictionaries（保持原行为）。
        let cfg = super::mock_reply("schema.getConfig", &json!({ "id": "double_pinyin" }));
        assert_eq!(
            cfg.pointer("/engine/pinyin/shuangpin/layout"),
            Some(&json!("ziranma"))
        );
    }

    #[test]
    fn mock_set_dict_enabled_persists_within_session() {
        // 保存 wubi86_extra=false 后，getConfig 应读回 enabled=false（mock 会话内记忆）。
        super::mock_reply(
            "schema.setDictEnabled",
            &json!({ "id": "wubi86", "dictId": "wubi86_extra", "enabled": false }),
        );
        let cfg = super::mock_reply("schema.getConfig", &json!({ "id": "wubi86" }));
        let dicts = cfg.get("dictionaries").and_then(|v| v.as_array()).unwrap();
        let extra = dicts
            .iter()
            .find(|d| d.get("id") == Some(&json!("wubi86_extra")))
            .unwrap();
        assert_eq!(
            extra.get("enabled"),
            Some(&json!(false)),
            "保存的开关应被 getConfig 读回"
        );
    }

    #[test]
    fn mock_set_dict_enabled_ok() {
        let r = super::mock_reply(
            "schema.setDictEnabled",
            &json!({ "id": "wubi86", "dictId": "wubi86_extra", "enabled": false }),
        );
        assert_eq!(r.get("ok"), Some(&json!(true)));
        assert_eq!(r.get("live"), Some(&json!(true)));
    }
}

/// 内置 capability 快照（与 src/assets 同一文件），mock 模式离线提供能力契约。
const MOCK_CAPABILITIES: &str = include_str!("assets/capabilities.snapshot.json");
const MOCK_CONFIG: &str = include_str!("mockdata/config.json");

/// 把一段嵌套配置摊平成 `前缀.a.b → 值`（叶子含数组），供 mock `schema.getSettings` 用。
fn mock_flatten(prefix: &str, v: &Value, out: &mut serde_json::Map<String, Value>) {
    match v.as_object() {
        Some(obj) => {
            for (k, child) in obj {
                mock_flatten(&format!("{prefix}.{k}"), child, out);
            }
        }
        None => {
            out.insert(prefix.to_string(), v.clone());
        }
    }
}

thread_local! {
    /// Mock 会话内的扩展词库开关记忆：(方案 id, 词库 id) → enabled。
    /// 让离线 mock 下「setDictEnabled 保存 → getConfig 重开」能保留改动，仅用于 UI 自测。
    static MOCK_DICT_OVERRIDES: std::cell::RefCell<std::collections::HashMap<(String, String), bool>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

/// 记录一次 mock setDictEnabled（会话内）。
fn record_mock_dict_override(schema_id: String, dict_id: String, enabled: bool) {
    MOCK_DICT_OVERRIDES.with(|m| m.borrow_mut().insert((schema_id, dict_id), enabled));
}

/// `sysDict.categories` 的 mock：五笔各版给主词库加三个附加库（同 getConfig 那份），拼音族
/// （`py` / `*sp` / 含 `pinyin`）给主词库（带子表）加几张细胞库与一张放入目录的；其余（混输、
/// 测试里的 `wb`）没有。按生效先后排、带 `order`。开关套用会话内经 setDictEnabled 记下的值。
fn mock_sys_dict_categories(params: &Value) -> Value {
    let id = params.get("schema").and_then(|v| v.as_str()).unwrap_or("");
    let mut v = if id.starts_with("wubi") && !id.contains("mixed") {
        json!([
            { "id": "wubi86_main", "label": "wubi86_jidian", "description": "",
              "group": null, "enabled": true, "source": "main", "count": MOCK_SYS_ENTRIES,
              "order": 1, "togglable": false },
            { "id": "wubi86_extra", "label": "扩展词库", "description": "新词、网络用语、生僻词等非常用词条",
              "group": null, "enabled": true, "source": "bundled", "count": 1843,
              "order": 2, "togglable": true },
            { "id": "wubi86_emoji", "label": "Emoji 表情", "description": "按五笔编码检索 emoji",
              "group": null, "enabled": true, "source": "bundled", "count": 270,
              "order": 3, "togglable": true },
            { "id": "wubi86_xzqy", "label": "行政区域", "description": "省市县区等地名词条",
              "group": "人名地名", "enabled": false, "source": "bundled", "count": 3208,
              "order": 4, "togglable": true }
        ])
    } else if id == "py" || id.ends_with("sp") || id.contains("pinyin") {
        json!([
            { "id": "pinyin_main", "label": "rime_frost", "description": "",
              "group": null, "enabled": true, "source": "main", "count": MOCK_SYS_ENTRIES,
              "order": 1, "togglable": false },
            { "id": "cell_exthot", "label": "网络热词", "description": "近年流行语与网络热词",
              "group": "网络", "enabled": false, "source": "bundled", "count": 2087,
              "order": 2, "togglable": true },
            { "id": "cell_idiom", "label": "成语", "description": "成语、俗语与古诗文名句",
              "group": "文史", "enabled": false, "source": "bundled", "count": 48721,
              "order": 3, "togglable": true },
            { "id": "cell_place", "label": "地名", "description": "地名与地铁站名",
              "group": "人名地名", "enabled": true, "source": "bundled", "count": 6401,
              "order": 4, "togglable": true },
            { "id": "cell_computer", "label": "计算机", "description": "计算机与互联网术语",
              "group": "专业术语", "enabled": false, "source": "bundled", "count": 31,
              "order": 5, "togglable": true },
            { "id": "dir:pinyin/ext/mine", "label": "我的行业词", "description": "自动识别：pinyin/ext/mine.dict.yaml",
              "group": null, "enabled": false, "source": "dir", "count": null,
              "order": 6, "togglable": true }
        ])
    } else {
        json!([])
    };
    if let Some(arr) = v.as_array_mut() {
        MOCK_DICT_OVERRIDES.with(|m| {
            let map = m.borrow();
            for d in arr.iter_mut() {
                if let Some(did) = d.get("id").and_then(|x| x.as_str()).map(str::to_string)
                    && let Some(&en) = map.get(&(id.to_string(), did))
                {
                    d["enabled"] = json!(en);
                }
            }
        });
    }
    v
}

/// mock 系统词库的条数（每本都一样，够翻三页）。
const MOCK_SYS_ENTRIES: u64 = 250;

/// mock 词库是不是拼音主库（带两张子表）。
fn mock_sys_has_tables(dict_id: &str) -> bool {
    dict_id == "pinyin_main"
}

/// `sysDict.header` 的 mock：清单里有的库才给，拼音主库带子表。
fn mock_sys_dict_header(params: &Value) -> Result<Value, String> {
    let schema = params.get("schema").and_then(|v| v.as_str()).unwrap_or("");
    let id = params.get("dictId").and_then(|v| v.as_str()).unwrap_or("");
    let cats = mock_sys_dict_categories(&json!({ "schema": schema }));
    let Some(c) = cats
        .as_array()
        .and_then(|a| a.iter().find(|c| c["id"] == id))
    else {
        return Err(format!("方案 {schema} 无系统词库 {id}"));
    };
    let tables = if mock_sys_has_tables(id) {
        json!([
            { "name": "cn_dicts/8105", "path": "/mock/pinyin/cn_dicts/8105.dict.yaml", "count": 100 },
            { "name": "cn_dicts/base", "path": "/mock/pinyin/cn_dicts/base.dict.yaml", "count": 150 }
        ])
    } else {
        json!([])
    };
    Ok(json!({
        "id": id,
        "label": c["label"],
        "source": c["source"],
        "name": c["label"],
        "version": "2026-11-11",
        "sort": "by_weight",
        "columns": ["text", "code", "weight"],
        "importTables": tables.as_array().map(|a| a.iter().map(|t| t["name"].clone()).collect::<Vec<_>>()),
        "notes": "示例词库\n来源: mock",
        "path": format!("/mock/schemas/{id}.dict.yaml"),
        "mtimeMs": 1_762_000_000_000u64,
        "count": c["count"],
        "tables": tables,
    }))
}

/// `sysDict.entries` 的 mock：每本 [`MOCK_SYS_ENTRIES`] 条（`ma{i}` / `词{i}` / 权重 `1000-i`），
/// 按编码前缀或词文本子串过滤（`mode` 缺省两者取并），按 `sort` / `order` 排序后分页；拼音主库
/// 前 100 条标子表 `cn_dicts/8105`、其余 `cn_dicts/base`。
fn mock_sys_dict_entries(params: &Value) -> Result<Value, String> {
    mock_sys_dict_header(params)?;
    let id = params.get("dictId").and_then(|v| v.as_str()).unwrap_or("");
    let q = params.get("query").and_then(|v| v.as_str()).unwrap_or("");
    let mode = params.get("mode").and_then(|v| v.as_str());
    let offset = params.get("offset").and_then(|v| v.as_u64()).unwrap_or(0) as usize;
    let limit = params.get("limit").and_then(|v| v.as_u64()).unwrap_or(100) as usize;
    let mut all: Vec<Value> = (0..MOCK_SYS_ENTRIES)
        .map(|i| {
            let table = if !mock_sys_has_tables(id) {
                ""
            } else if i < 100 {
                "cn_dicts/8105"
            } else {
                "cn_dicts/base"
            };
            json!({ "code": format!("ma{i}"), "text": format!("词{i}"), "weight": 1000 - i as i64, "table": table })
        })
        .filter(|r| {
            let by_code = || r["code"].as_str().is_some_and(|c| c.starts_with(q));
            let by_text = || r["text"].as_str().is_some_and(|t| t.contains(q));
            q.is_empty()
                || match mode {
                    Some("code") => by_code(),
                    Some("text") => by_text(),
                    _ => by_code() || by_text(),
                }
        })
        .collect();
    if let Some(key) = params.get("sort").and_then(|v| v.as_str()) {
        match key {
            "weight" => all.sort_by_key(|r| r["weight"].as_i64()),
            "code" | "text" => all.sort_by(|a, b| a[key].as_str().cmp(&b[key].as_str())),
            other => return Err(format!("未知排序列: {other}")),
        }
        if params.get("order").and_then(|v| v.as_str()) == Some("desc") {
            all.reverse();
        }
    }
    Ok(json!({
        "total": all.len(),
        "rows": all.into_iter().skip(offset).take(limit).collect::<Vec<_>>(),
    }))
}

/// 把会话内记忆的开关套用到 getConfig 返回的 dictionaries[*].enabled 上。
fn apply_mock_dict_overrides(schema_id: &str, cfg: &mut Value) {
    let Some(arr) = cfg.get_mut("dictionaries").and_then(|d| d.as_array_mut()) else {
        return;
    };
    MOCK_DICT_OVERRIDES.with(|m| {
        let map = m.borrow();
        for d in arr.iter_mut() {
            if let Some(did) = d.get("id").and_then(|x| x.as_str()).map(str::to_string)
                && let Some(&en) = map.get(&(schema_id.to_string(), did))
            {
                d["enabled"] = json!(en);
            }
        }
    });
}

thread_local! {
    /// 测试专用：临时顶替 `schema.getConfig` mock 返回的 `followedBehavior.layout`。
    ///
    /// 生产 mock 恒定返回 `"horizontal"`（见下方 `mock_followed_layout`）——离线截图/
    /// 手测不需要这一项会变。只有验证「下拉首项文案随每次打开对话框重算」的用例
    /// （schema_manager.rs `follow_labels_reseeded_on_each_open`）需要在两次
    /// `open_settings_at_id` 之间换一个不同的跟随值，模拟「全局页配置在两次打开之间
    /// 变了」，故给它一个显式的、测试主动摆值的开关，不用不可控的调用计数
    /// （那会让恰好共享同一测试线程的其它用例被悄悄牵连，破坏「测试要确定性」）。
    static MOCK_FOLLOWED_LAYOUT: std::cell::Cell<Option<&'static str>> =
        std::cell::Cell::new(None);
}

/// 供测试设置/清空上面那个顶替值。测试用完必须传 `None` 清空，否则会漏到下一个用例。
#[cfg(test)]
pub(crate) fn set_mock_followed_layout(v: Option<&'static str>) {
    MOCK_FOLLOWED_LAYOUT.with(|c| c.set(v));
}

/// `schema.getConfig` mock 里 `followedBehavior.layout` 的取值：默认恒定 `"horizontal"`，
/// 测试可用 [`set_mock_followed_layout`] 顶替。
fn mock_followed_layout() -> &'static str {
    MOCK_FOLLOWED_LAYOUT
        .with(|c| c.get())
        .unwrap_or("horizontal")
}

/// 统计样例的确定性伪随机源：同一天恒定，故截图可复现（不用 rand，避免引入依赖）。
fn mock_noise(seed: u64, salt: u64) -> u64 {
    let mut x = seed
        .wrapping_mul(6_364_136_223_846_793_005)
        .wrapping_add(salt.wrapping_mul(1_442_695_040_888_963_407));
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
    x ^= x >> 29;
    x
}

/// 统计页离线样例：区间内逐日生成（含零值日），形状对齐 core `daily_item_json`。
///
/// 刻意做出「工作日多、周末少、偶有整日空档」的分布，否则热力图全是同一档色阶，
/// 截图核对色阶与留白就失去意义。
fn mock_stats_daily(params: &Value) -> Value {
    use chrono::Datelike;
    // 按设备错开样例：同一设备恒定，「全部设备」（缺省）沿用原样例。
    let dev_salt = match params.get("device").and_then(|v| v.as_str()) {
        None | Some("all") | Some("") => 0,
        Some(d) => d.bytes().fold(7u64, |a, b| a * 31 + b as u64),
    };
    let get = |k: &str| params.get(k).and_then(|v| v.as_str()).unwrap_or("");
    let parse = |s: &str| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok();
    let (Some(from), Some(to)) = (parse(get("from")), parse(get("to"))) else {
        return json!([]);
    };

    let mut out = Vec::new();
    let mut cur = from;
    while cur <= to {
        let seed = (cur.num_days_from_ce() as u64).wrapping_add(dev_salt.wrapping_mul(1_000_003));
        let weekday = cur.weekday().num_days_from_monday();
        // 8% 的日子整日无输入（休假/未开机）；周末产出约为工作日四成。
        let idle = mock_noise(seed, 1) % 100 < 8;
        let scale = if weekday >= 5 { 0.4 } else { 1.0 };
        let base = if idle {
            0
        } else {
            ((800 + mock_noise(seed, 2) % 3_700) as f64 * scale) as u32
        };

        let chinese = base * 70 / 100;
        let english = base * 18 / 100;
        let punct = base * 8 / 100;
        let other = base - chinese - english - punct;
        let total = base;

        // 时段：上午 9-12、下午 14-18、晚间 20-23 三个峰，其余低谷。
        let mut hours = [0u32; 24];
        if total > 0 {
            let weights: [u32; 24] = [
                0, 0, 0, 0, 0, 0, 1, 2, 4, 9, 10, 9, 5, 6, 9, 10, 9, 8, 5, 4, 7, 8, 6, 3,
            ];
            let wsum: u32 = weights.iter().sum();
            let mut acc = 0u32;
            for h in 0..24 {
                // 末位吸收余数，保证 sum(hours) == total（页面按今日总量算占比）。
                hours[h] = if h == 23 {
                    total - acc
                } else {
                    let v = total * weights[h] / wsum;
                    acc += v;
                    v
                };
            }
        }

        let commit_count = total / 3;
        // 码长以 4 码为主，符合码表方案的实际分布。
        let cld_w = [2u32, 8, 22, 52, 12, 4];
        let mut code_len_dist = [0u32; 6];
        let mut cl_sum = 0u32;
        for (i, w) in cld_w.iter().enumerate() {
            code_len_dist[i] = commit_count * w / 100;
            cl_sum += code_len_dist[i] * (i as u32 + 1);
        }
        let code_len_count: u32 = code_len_dist.iter().sum();
        // 候选位置：首选约 78%，越靠后越少。
        let cpd_w = [78u32, 13, 5, 3, 1];
        let mut cand_pos_dist = [0u32; 5];
        for (i, w) in cpd_w.iter().enumerate() {
            cand_pos_dist[i] = commit_count * w / 100;
        }

        // 活跃秒数反推出 55~85 字/分的速度区间。
        let speed = 55 + mock_noise(seed, 3) % 31;
        let active_seconds = if total > 0 {
            (total as u64 * 60 / speed) as u32
        } else {
            0
        };

        // 双方案共存，便于验证「方案占比」条形图（id 取自 mock 的 schema.list）。
        let wubi = total * 62 / 100;
        let pinyin = total - wubi;
        let by_schema = if total > 0 {
            json!({
                "wubi86": { "tc": wubi, "cn": wubi / 3, "cls": cl_sum * 62 / 100,
                            "clc": code_len_count * 62 / 100, "cpd": cand_pos_dist },
                "pinyin_simp": { "tc": pinyin, "cn": pinyin / 3, "cls": cl_sum * 38 / 100,
                                 "clc": code_len_count * 38 / 100, "cpd": cand_pos_dist },
            })
        } else {
            json!({})
        };

        out.push(json!({
            "d": cur.format("%Y-%m-%d").to_string(),
            "tc": total, "cc": chinese, "ec": english, "pc": punct, "oc": other,
            "h": hours, "cn": commit_count,
            "cls": cl_sum, "clc": code_len_count,
            "cld": code_len_dist, "cpd": cand_pos_dist,
            "as": active_seconds, "bs": by_schema,
            "src": [commit_count, 0, 0],
        }));
        cur += chrono::Duration::days(1);
    }
    json!(out)
}

/// 统计概览样例（17 字段，形状对齐 core `web_stats_summary`）。
///
/// 由 `mock_stats_daily` 的同一份样例汇总而来——两个接口若各编各的，
/// 页面上「今日输入」和热力图最后一格会对不上，离线核对反而误导。
fn mock_stats_summary(params: &Value) -> Value {
    let today = chrono::Local::now();
    let from = (today - chrono::Duration::days(180))
        .format("%Y-%m-%d")
        .to_string();
    let to = today.format("%Y-%m-%d").to_string();
    let device = params.get("device").cloned().unwrap_or(Value::Null);
    let days = mock_stats_daily(&json!({ "from": from, "to": to, "device": device }));
    let days = days.as_array().cloned().unwrap_or_default();
    let num = |d: &Value, k: &str| d.get(k).and_then(|v| v.as_u64()).unwrap_or(0);

    let last = days.last().cloned().unwrap_or_else(|| json!({}));
    let today_chars = num(&last, "tc");
    let window_total: u64 = days.iter().map(|d| num(d, "tc")).sum();
    let active_days = days.iter().filter(|d| num(d, "tc") > 0).count() as u64;
    // 窗口外还有更早的历史，累计量取窗口和的 1.6 倍，避免「累计 == 半年」的失真。
    let total_chars = window_total * 8 / 5;

    // 连续天数：从今天往回数到第一个空白日。
    let streak_current = days.iter().rev().take_while(|d| num(d, "tc") > 0).count() as u64;
    let streak_max = streak_current.max(21);

    let (max_day_chars, max_day_date) = days.iter().fold((0u64, String::new()), |acc, d| {
        let t = num(d, "tc");
        if t > acc.0 {
            (
                t,
                d.get("d")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string(),
            )
        } else {
            acc
        }
    });

    let week_chars: u64 = days.iter().rev().take(7).map(|d| num(d, "tc")).sum();
    let month_chars: u64 = days.iter().rev().take(30).map(|d| num(d, "tc")).sum();
    let cl_sum: u64 = days.iter().map(|d| num(d, "cls")).sum();
    let cl_cnt: u64 = days.iter().map(|d| num(d, "clc")).sum();
    let first_sel: u64 = days
        .iter()
        .map(|d| {
            d.get("cpd")
                .and_then(|v| v.as_array())
                .and_then(|a| a.first())
                .and_then(|v| v.as_u64())
                .unwrap_or(0)
        })
        .sum();
    let cand_sel: u64 = days
        .iter()
        .map(|d| {
            d.get("cpd")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|v| v.as_u64()).sum::<u64>())
                .unwrap_or(0)
        })
        .sum();
    let active_sec: u64 = days.iter().map(|d| num(d, "as")).sum();
    let speed = |chars: u64, secs: u64| if secs == 0 { 0 } else { chars * 60 / secs };

    json!({
        "today_chars": today_chars,
        "today_chinese": num(&last, "cc"),
        "today_english": num(&last, "ec"),
        "total_chars": total_chars,
        "active_days": active_days,
        "daily_avg": if active_days > 0 { total_chars / active_days } else { 0 },
        "streak_current": streak_current,
        "streak_max": streak_max,
        "week_chars": week_chars,
        "month_chars": month_chars,
        "max_day_chars": max_day_chars,
        "max_day_date": max_day_date,
        "avg_code_len": if cl_cnt > 0 { cl_sum as f64 / cl_cnt as f64 } else { 0.0 },
        "first_select_rate": if cand_sel > 0 { first_sel as f64 / cand_sel as f64 } else { 0.0 },
        "today_speed": speed(today_chars, num(&last, "as")),
        "overall_speed": speed(window_total, active_sec),
        "max_speed": 118,
    })
}

/// mock 出码：每字取一个占位字母；含 BMP 外字符（扩展区生僻字）时回空串，
/// 用来复现真实出码里「方案未配拆字 → 出不了码」这一支。
fn mock_word_code(text: &str) -> String {
    if text.is_empty() || text.chars().any(|c| c as u32 > 0xFFFF) {
        return String::new();
    }
    text.chars()
        .zip("abcdefghijklmnopqrstuvwxyz".chars().cycle())
        .map(|(_, letter)| letter)
        .collect()
}

/// Mock 模式的完整结果：**先判错再取值**。
///
/// 没有这一层的话 mock 只会 `Ok`，而统一导入通路恰恰靠「`scheme.previewImportText`
/// 报 `not_schema_text:`」来回落片段管线——离线模式下每段文本都会被当成方案信封，
/// 片段导入整条路走不到。
/// mock 的主题预览回执：按 mock `theme.list` 的三个主题各一张小图，其余（包 / 文本 / 缺省）
/// 用 default 那张；`no-such-theme` 回失败，离线也看得到占位格。
fn mock_theme_preview(item: &Value) -> Value {
    use base64::Engine;
    // 草稿预览（`ui` 参数）不给 name 时按草稿里的主题出图，同 core。
    let name = item
        .get("name")
        .or_else(|| item.pointer("/ui/theme/name"))
        .and_then(Value::as_str);
    let png: &[u8] = match name {
        Some("no-such-theme") => return json!({ "ok": false, "error": "找不到主题" }),
        Some("jade") => include_bytes!("mockdata/theme_previews/jade.png"),
        Some("mono") => include_bytes!("mockdata/theme_previews/mono.png"),
        _ => include_bytes!("mockdata/theme_previews/default.png"),
    };
    json!({
        "ok": true,
        "width": 240,
        "height": 64,
        "hash": format!("mock-{}", png.len()),
        "cached": false,
        "png": base64::engine::general_purpose::STANDARD.encode(png),
    })
}

fn mock_result(method: &str, params: &Value) -> Result<Value, String> {
    #[cfg(test)]
    MOCK_CALLS.with(|c| c.borrow_mut().push((method.to_string(), params.clone())));
    #[cfg(test)]
    if let Some(r) = FORCED_REPLIES.with(|f| {
        f.borrow()
            .iter()
            .find(|(m, _)| m == method)
            .map(|(_, r)| r.clone())
    }) {
        return Ok(r);
    }
    match mock_error(method, params) {
        Some(e) => Err(e),
        None => Ok(mock_reply(method, params)),
    }
}

#[cfg(test)]
thread_local! {
    /// Mock 模式下按序记录每次调用的 (method, params)。
    ///
    /// 返回值对不对是一回事，**请求里少个字段**是另一回事——后者只有接上真实 core
    /// 才会暴露，本地怎么点都是绿的。多步编排（导入两法 + applyPatch）尤其需要锁住
    /// 发出去的参数形状与先后顺序。mock 分支不 spawn 线程，与调用方同线程，故
    /// thread_local 够用。
    static MOCK_CALLS: std::cell::RefCell<Vec<(String, Value)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

#[cfg(test)]
thread_local! {
    /// 测试用：让某个方法在 mock 下强制返回错误（覆盖 `mock_error` 里的常规判定）。
    static FORCED_ERRORS: std::cell::RefCell<Vec<(String, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 测试用：让 `method` 在 mock 下返回 `Err(msg)`；`msg = None` 撤销。
#[cfg(test)]
pub(crate) fn force_mock_error(method: &str, msg: Option<&str>) {
    FORCED_ERRORS.with(|f| {
        let mut f = f.borrow_mut();
        f.retain(|(m, _)| m != method);
        if let Some(msg) = msg {
            f.push((method.to_string(), msg.to_string()));
        }
    });
}

#[cfg(test)]
thread_local! {
    /// 测试用：让某个方法在 mock 下返回指定值（覆盖 `mock_reply` 的常规应答）。
    static FORCED_REPLIES: std::cell::RefCell<Vec<(String, Value)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

/// 测试用：让 `method` 在 mock 下返回 `reply`；`None` 撤销。
#[cfg(test)]
pub(crate) fn force_mock_reply(method: &str, reply: Option<Value>) {
    FORCED_REPLIES.with(|f| {
        let mut f = f.borrow_mut();
        f.retain(|(m, _)| m != method);
        if let Some(r) = reply {
            f.push((method.to_string(), r));
        }
    });
}

/// 取走并清空本线程记录的 mock 调用（取走语义：便于「清场 → 触发 → 断言」）。
#[cfg(test)]
pub(crate) fn take_mock_calls() -> Vec<(String, Value)> {
    MOCK_CALLS.with(|c| std::mem::take(&mut *c.borrow_mut()))
}

/// mock 侧会「失败」的调用。目前只有文本信封两法：内容不是信封时按跨仓契约回
/// `not_schema_text:` 前缀的错误（见 `package-format.md` §3.4）。
/// core 的 `data.locate {path}` 在数据目录根下认的文件（`wind-store` `classify_text_path`）。
/// 单段且无扩展名的是方案目录，也认。
const MOCK_LOCATABLE_ROOT_FILES: &[&str] = &[
    "phrases.dict.yaml",
    "quick_format.toml",
    "common_chars.yaml",
    "completion.table.yaml",
    "pinyin_misread.yaml",
];

/// mock 下点过「清除同步配置」：状态与设置按未配置回，直到再次保存设置或导入配置文本。
static MOCK_SYNC_CLEARED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

fn mock_sync_cleared() -> bool {
    MOCK_SYNC_CLEARED.load(std::sync::atomic::Ordering::Relaxed)
}

fn set_mock_sync_cleared(on: bool) {
    MOCK_SYNC_CLEARED.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// mock 的同步密钥：形状同 core（52 个 base32 小写字符，每 4 个用 `-` 连）。
const MOCK_SYNC_KEY: &str = "rvzs-5yal-4xrm-gn2s-q42g-dxzq-g4da-2sqx-qq22-zhsg-xxd4-5tob-m73a";
/// mock 重置远端后的新密钥。
const MOCK_SYNC_RESET_KEY: &str =
    "irbl-k3kc-mrtv-7obb-2dtc-24bz-fdxd-3z3k-rbjw-pquj-q6ay-eoee-2qua";

/// `WIND_RPC_MOCK_KEY_STATE`：mock 的密钥状态覆盖；不认识的值当没设。
fn mock_key_state() -> Option<&'static str> {
    let v = std::env::var("WIND_RPC_MOCK_KEY_STATE").ok()?;
    ["none", "free", "circle", "locked"]
        .into_iter()
        .find(|s| *s == v)
}

/// 去掉空白与连字符、转小写（同 core `from_key_string` 的宽容度）。
fn mock_clean_key(s: &str) -> String {
    s.chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '－' | '—' | '–'))
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// mock 的密钥格式与弱密钥错误（`set_key` 与指定密钥建库共用）：文案同 core `commands.rs`。
fn mock_key_format_error(raw: &str) -> Option<String> {
    let key = mock_clean_key(raw);
    if key.is_empty() {
        return Some("请填写同步密钥".into());
    }
    if key.chars().count() != 52 {
        return Some("同步密钥长度不对".into());
    }
    if !key
        .chars()
        .all(|c| c.is_ascii_lowercase() || ('2'..='7').contains(&c))
    {
        return Some("同步密钥含非法字符".into());
    }
    let first = key.chars().next();
    if key.chars().all(|c| Some(c) == first) {
        return Some("这把密钥太规律，请用随机生成的".into());
    }
    None
}

/// mock 的 `set_key` 错误：格式之外再看密钥状态。
fn mock_set_key_error(args: &Value) -> Option<String> {
    if let Some(e) = mock_key_format_error(args["key"].as_str().unwrap_or("")) {
        return Some(e);
    }
    let state = mock_key_state().unwrap_or("locked");
    if state == "locked" {
        return Some("本机已在用同步库，请到「重置远端」里使用指定密钥，或先关闭文件同步".into());
    }
    if state == "circle" && args["confirm"].as_bool() != Some(true) {
        return Some("设置后本机会离开当前互联圈，请确认（confirm_leave_circle）".into());
    }
    None
}

fn mock_error(method: &str, params: &Value) -> Option<String> {
    if matches!(
        method,
        "emoji.saveEntry"
            | "emoji.deleteEntry"
            | "emoji.createTable"
            | "emoji.exportTable"
            | "emoji.deleteTable"
            | "config.setEmojiModule"
    ) {
        return Some("模拟模式只预览，不保存文件".into());
    }
    #[cfg(test)]
    if let Some(e) = FORCED_ERRORS.with(|f| {
        f.borrow()
            .iter()
            .find(|(m, _)| m == method)
            .map(|(_, e)| e.clone())
    }) {
        return Some(e);
    }
    match method {
        // 同 core `classify_text_path`：数据目录根下只认这几个文件，其余报「不在用户文本目录内」
        "data.locate" => params
            .get("path")
            .and_then(|v| v.as_str())
            .filter(|p| p.contains('.') && !p.contains('/'))
            .filter(|p| !MOCK_LOCATABLE_ROOT_FILES.contains(p))
            .map(|p| format!("路径不在用户文本目录内：{p}")),
        "scheme.previewImportText" | "scheme.importText" => {
            let text = params.get("text").and_then(|v| v.as_str()).unwrap_or("");
            (!mock_is_schema_text(text))
                .then(|| "not_schema_text: 缺少 package.kind = \"schema_text\"".to_string())
        }
        // 同步：远端已有同步库时不能再建（`WIND_RPC_MOCK_SYNC=fresh` 时为空）；`wrong` 打头的密钥不对。
        "sync.command" => {
            let fresh = std::env::var("WIND_RPC_MOCK_SYNC").as_deref() == Ok("fresh");
            match params.get("op").and_then(|v| v.as_str()) {
                // 指定密钥（同 core）：locked 拒绝、circle 要 confirm、格式与弱密钥按串判。
                Some("set_key") => mock_set_key_error(&params["args"]),
                Some("create_key") if !fresh => {
                    Some("远端已有同步库，请粘贴同步密钥加入".to_string())
                }
                // 用指定的密钥建库：格式与弱密钥同 core
                Some("create_key") => params["args"]["key"]
                    .as_str()
                    .and_then(mock_key_format_error),
                // 远端其实是空的（`WIND_RPC_MOCK_SYNC=fresh`）：加入报「远端还没有同步库」
                Some("import_key") if fresh => {
                    Some("远端还没有同步库，请改为创建同步库".to_string())
                }
                Some("import_key")
                    if params["args"]["key"]
                        .as_str()
                        .is_some_and(|k| k.trim().starts_with("wrong")) =>
                {
                    Some("同步密钥不对".to_string())
                }
                _ => None,
            }
        }
        // 系统词库查看：清单里没有的库报错（同 core 的「无系统词库」），词条另有未知排序列。
        "sysDict.header" => mock_sys_dict_header(params).err(),
        "sysDict.entries" => mock_sys_dict_entries(params).err(),
        // 系统词库开关：同下面的分库开关，`bad` 打头的方案报错。
        "schema.setDictEnabled"
            if params
                .get("id")
                .and_then(|v| v.as_str())
                .is_some_and(|id| id.starts_with("bad")) =>
        {
            Some("mock: 开关失败".to_string())
        }
        // 分库开关：方案 id 以 `bad` 打头时报错，供离线走通「折叠域成员改到一半失败 → 回滚」。
        "userDicts.setEnabled"
            if params
                .get("schemaId")
                .and_then(|v| v.as_str())
                .is_some_and(|id| id.starts_with("bad")) =>
        {
            Some("mock: 开关失败".to_string())
        }
        // 删除 / 转正失败：词条文本（单条的 `text`，或批量 `items` 里任一条的 `text`）为此记号时
        // `*.remove` / `*.promote` 报错，供离线走通失败那条路。
        m if m.ends_with(".remove") || m.ends_with(".promote") => {
            let is_fail =
                |v: &Value| v.get("text").and_then(|t| t.as_str()) == Some(MOCK_FAIL_TEXT);
            let hit = is_fail(params)
                || params
                    .get("items")
                    .and_then(|v| v.as_array())
                    .is_some_and(|a| a.iter().any(is_fail));
            hit.then(|| "mock: 写入失败".to_string())
        }
        // compat.*：进程名为此记号时写方法报错（形状照核心真实的补丁被拒信息），
        // 供离线走通「写失败 → toast 核心的中文报错」那条路。
        // compat.import：内容里带 MOCK_FAIL_TEXT 时预览 / 提交都报错（模拟核心断线 / 拒绝）。
        "compat.import"
            if params
                .get("content")
                .and_then(|v| v.as_str())
                .is_some_and(|c| c.contains(MOCK_FAIL_TEXT)) =>
        {
            Some("mock: 导入失败".to_string())
        }
        m if m.starts_with("compat.")
            && params.get("process").and_then(|v| v.as_str()) == Some(MOCK_COMPAT_FAIL_PROCESS) =>
        {
            Some("字段 first_show_mode 的值 \"bogus\" 无效".to_string())
        }
        _ => None,
    }
}

/// 互传小窗与传输卡的样例 id（`--transfer` 截图用这个）。
const MOCK_TRANSFER_PENDING: &str = "laptop-2x9k-1795000000000-ab12";

/// `sync.status` 的 `transfers`（服务的 `TransferItem`，最近在前）。
fn mock_transfers() -> Value {
    if std::env::var_os("WIND_RPC_MOCK_XFER_COUNT").is_some() {
        return json!([]);
    }
    let now = chrono::Utc::now().timestamp_millis();
    json!([
        { "id": MOCK_TRANSFER_PENDING, "name": "setup-tool.exe", "size": 48_234_496u64,
          "peer": "笔记本", "dir": "in", "state": "pending", "done": 0,
          "expires_at_ms": now + 272_000, "risky": true },
        { "id": "phone-81ab-1794999990000-cd34", "name": "旅行照片.zip", "size": 157_286_400u64,
          "peer": "Pixel 8", "dir": "in", "state": "active", "done": 62_914_560u64 },
        { "id": "desk-7f3k-1794999900000-ef56", "name": "季度报告.pdf", "size": 2_411_724u64,
          "peer": "笔记本", "dir": "out", "state": "done", "done": 2_411_724u64 }
    ])
}

/// `transfer_list`（同步进程的传输记录，最近在前）。
fn mock_transfer_records() -> Value {
    let now = chrono::Utc::now().timestamp_millis();
    // 截图核对记录框固定大小用：`WIND_RPC_MOCK_XFER_COUNT=n` 返回 n 条（0 为空）
    if let Some(n) = std::env::var("WIND_RPC_MOCK_XFER_COUNT")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
    {
        let rows: Vec<Value> = (0..n)
            .map(|i| {
                json!({ "id": format!("desk-7f3k-{}-{i:04}", 1_794_000_000_000u64 + i as u64),
                  "dir": if i % 2 == 0 { "out" } else { "in" }, "peer": "笔记本",
                  "name": format!("文件{i}.pdf"), "size": 1_048_576u64,
                  "ts": now - 60_000 * i as i64, "state": "done", "path": "" })
            })
            .collect();
        return Value::Array(rows);
    }
    json!([
        { "id": "desk-7f3k-1794999900000-ef56", "dir": "out", "peer": "笔记本", "name": "季度报告.pdf",
          "size": 2_411_724u64, "ts": now - 120_000, "state": "done",
          "path": std::env::current_exe().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default() },
        { "id": "phone-81ab-1794990000000-aa01", "dir": "in", "peer": "Pixel 8", "name": "会议纪要.docx",
          "size": 86_016u64, "ts": now - 3_600_000, "state": "done",
          "path": "/home/me/Downloads/清风接收/会议纪要.docx" },
        { "id": "laptop-2x9k-1794900000000-bb02", "dir": "in", "peer": "笔记本", "name": "安装包.msi",
          "size": 734_003_200u64, "ts": now - 26 * 3_600_000, "state": "rejected", "path": "" },
        { "id": "desk-7f3k-1794800000000-cc03", "dir": "out", "peer": "Pixel 8", "name": "视频素材.mp4",
          "size": 1_288_490_188u64, "ts": now - 3 * 86_400_000, "state": "failed",
          "path": "/home/me/视频/视频素材.mp4" }
    ])
}

/// 见 [`mock_error`]：`compat.*` 的 `process` 为此值时 mock 报错。
pub(crate) const MOCK_COMPAT_FAIL_PROCESS: &str = "fail.exe";

/// 见 [`mock_error`]：`*.remove` 的 `text` 为此值时 mock 报错。
pub(crate) const MOCK_FAIL_TEXT: &str = "mock_fail";

/// mock 的信封判定：只看 `kind` 是否声明为 `schema_text`（真实解析在 core 侧，
/// 这里只需分出「信封 / 不是信封」两支供离线走通两条通路）。
fn mock_is_schema_text(text: &str) -> bool {
    text.contains("kind = \"schema_text\"") || text.contains("kind = 'schema_text'")
}

/// 导入文本里带这个记号时，mock 把说明（§2.3）撑到 core 限额上限。
///
/// 说明是分发者提供的任意文本，`description` 限额 4000 字符——足以把对话框顶出
/// 屏幕。样例说明都是两三行的短文本，光靠它们离线怎么点都看不出封顶有没有生效。
const MOCK_LONG_INFO_MARK: &str = "mock_long_info";

fn mock_wants_long_info(params: &Value) -> bool {
    params
        .get("text")
        .and_then(|v| v.as_str())
        .is_some_and(|t| t.contains(MOCK_LONG_INFO_MARK))
}

/// core 限额上限的说明：title 恰 200 字符、description 恰 4000 字符。
fn mock_limit_info() -> Value {
    let title: String = "分发者可以把标题一直写到限额上限而不报错，"
        .chars()
        .cycle()
        .take(200)
        .collect();
    let mut desc = String::new();
    let mut i = 1;
    while desc.chars().count() < 4000 {
        desc.push_str(&format!("第 {i} 行说明：分发者提供的任意文本。\n"));
        i += 1;
    }
    let description: String = desc.chars().take(4000).collect();
    json!({ "title": title, "description": description })
}

/// mock 侧判断导入目标是不是拼音族方案（按 schemaId 命名约定）。
///
/// 只服务于 mock 的形状分流：真实 core 走 `schema_engine_type`，与本函数无关。
fn mock_target_is_pinyin(params: &Value) -> bool {
    params
        .get("schemaId")
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.contains("pinyin") || s.contains("shuangpin"))
}

/// `correction.conflictExample` 的离线回包：只认得设计里那个例子（`uen=un`），其余无冲突。
fn mock_conflict_example(params: &Value) -> Value {
    let rule = params.get("rule").and_then(Value::as_str).unwrap_or("");
    match rule.split_once('=') {
        Some((w, c)) if !w.trim().is_empty() && !c.trim().is_empty() => {
            let example = (rule == "uen=un").then_some("tuen = tu+en");
            json!({ "valid": true, "example": example })
        }
        _ => json!({ "valid": false, "reason": "缺少 `=`" }),
    }
}

/// 离线预览样例：id / 词 / 语种与 core `template_preview::SAMPLES` 一致，变量只抄注释常用的几个。
struct MockSample {
    id: &'static str,
    text: &'static str,
    lang: &'static str,
    pinyin: &'static str,
    shuangpin: &'static str,
    code_hint: &'static str,
    code_rev: &'static str,
    /// 整段求值取首字，同 core。
    chaizi: &'static str,
    chaizi_code: &'static str,
    dict: &'static str,
    dict_id: &'static str,
    dict_by_id: &'static str,
    emoji: &'static str,
}

const fn mock_zh(
    id: &'static str,
    text: &'static str,
    v: [&'static str; 8],
    emoji: &'static str,
) -> MockSample {
    MockSample {
        id,
        text,
        lang: "zh",
        pinyin: v[0],
        shuangpin: v[1],
        code_hint: v[2],
        code_rev: v[3],
        chaizi: v[4],
        chaizi_code: v[5],
        dict: v[6],
        dict_id: "zh_en",
        dict_by_id: v[7],
        emoji,
    }
}

const fn mock_en(text: &'static str, dict: &'static str, emoji: &'static str) -> MockSample {
    MockSample {
        id: text,
        text,
        lang: "en",
        pinyin: "",
        shuangpin: "",
        code_hint: "",
        code_rev: "",
        chaizi: "",
        chaizi_code: "",
        dict,
        dict_id: "en_zh",
        dict_by_id: dict,
        emoji,
    }
}

const MOCK_SAMPLES: &[MockSample] = &[
    mock_zh(
        "nihao",
        "你好",
        [
            "nǐ hǎo",
            "nihc",
            "hao",
            "wqvb",
            "亻尔",
            "wqiy",
            "hello",
            "int. hello",
        ],
        "👋",
    ),
    mock_zh(
        "zhongwen",
        "中文",
        [
            "zhōng wén",
            "vswf",
            "wen",
            "khyy",
            "口丨",
            "khk",
            "n. Chinese language",
            "n. Chinese language",
        ],
        "🀄",
    ),
    mock_zh(
        "shurufa",
        "输入法",
        [
            "shū rù fǎ",
            "uurufa",
            "rufa",
            "ltif",
            "车俞",
            "lwgj",
            "n. input method",
            "n. input method",
        ],
        "⌨️",
    ),
    mock_en("apple", "n. 苹果", "🍎"),
    mock_en("hello", "int. 喂；你好", "👋"),
    mock_en("world", "n. 世界", "🌍"),
];

impl MockSample {
    /// 一个变量的样例值；`None` = 离线不认识（原样回显）。
    fn var(&self, name: &str, arg: Option<&str>) -> Option<&'static str> {
        Some(match name {
            "pinyin" => self.pinyin,
            "shuangpin" => self.shuangpin,
            "code_hint" => self.code_hint,
            "code_rev" | "code" => self.code_rev,
            "chaizi" => self.chaizi,
            "chaizi_code" => self.chaizi_code,
            "emoji" => self.emoji,
            "dict" => match arg {
                Some(id) if id == self.dict_id => self.dict_by_id,
                Some(_) => "",
                None => self.dict,
            },
            _ => return None,
        })
    }

    /// 离线的简化求值：`${a|b:参数}` 取第一个非空、`{…}` 里变量全空则整段消失、`$[色]{…}`
    /// 只留正文。返回 `(文字, 有变量非空, 有变量)`。
    fn eval(&self, tpl: &str) -> (String, bool, bool) {
        let b = tpl.as_bytes();
        let close_of = |from: usize| -> Option<usize> {
            let mut depth = 0usize;
            for (i, &c) in b.iter().enumerate().skip(from) {
                match c {
                    b'{' => depth += 1,
                    b'}' if depth == 0 => return Some(i),
                    b'}' => depth -= 1,
                    _ => {}
                }
            }
            None
        };
        let (mut out, mut filled, mut any) = (String::new(), false, false);
        let mut i = 0;
        while i < b.len() {
            if tpl[i..].starts_with("${")
                && let Some(end) = close_of(i + 2)
            {
                any = true;
                let mut known = true;
                let v = tpl[i + 2..end]
                    .split('|')
                    .map(|alt| {
                        let (n, a) = alt
                            .split_once(':')
                            .map_or((alt, None), |(n, a)| (n, Some(a)));
                        let v = self.var(n.trim(), a.map(str::trim));
                        known &= v.is_some();
                        v.unwrap_or("")
                    })
                    .find(|v| !v.is_empty());
                match v {
                    Some(v) => {
                        out.push_str(v);
                        filled = true;
                    }
                    None if !known => out.push_str(&tpl[i..=end]),
                    None => {}
                }
                i = end + 1;
            } else if tpl[i..].starts_with("$[")
                && let Some(spec) = tpl[i..].find("]{").map(|k| i + k)
                && let Some(end) = close_of(spec + 2)
            {
                let (t, f, a) = self.eval(&tpl[spec + 2..end]);
                out.push_str(&t);
                (filled, any) = (filled || f, any || a);
                i = end + 1;
            } else if b[i] == b'{'
                && let Some(end) = close_of(i + 1)
            {
                let (t, f, a) = self.eval(&tpl[i + 1..end]);
                if f || !a {
                    out.push_str(&t);
                }
                (filled, any) = (filled || f, any || a);
                i = end + 1;
            } else {
                let ch = tpl[i..].chars().next().unwrap_or(' ');
                out.push(ch);
                i += ch.len_utf8();
            }
        }
        (out, filled, any)
    }
}

/// `appearance.previewTemplate` 的离线回包（设置端模板预览行）。
///
/// 真实求值要变量样例与主题，都在 core；离线只求**形状与坐标系**对：注释按 `sample`（缺省
/// 「你好」）用简化求值出文字（有 `$[` 时整段给强调色），`$[…]` 里既不是 `#` 色值也不是标准
/// 色名的，按 core 的口径报一条问题——区间是**模板**里的字节偏移，截图里能看到问题落回输入框
/// 的哪一段。
fn mock_preview_template(params: &Value) -> Value {
    const NAMES: &[(&str, [u8; 4], [u8; 4])] = &[
        ("text", [30, 30, 30, 255], [255, 255, 255, 255]),
        ("text_dim", [100, 100, 100, 255], [189, 189, 189, 255]),
        ("text_hint", [150, 150, 150, 255], [160, 160, 160, 255]),
        ("accent", [66, 133, 244, 255], [138, 180, 248, 255]),
        ("accent_text", [37, 99, 235, 255], [138, 180, 248, 255]),
        ("success", [30, 142, 62, 255], [129, 201, 149, 255]),
        ("warning", [176, 96, 0, 255], [253, 214, 99, 255]),
        ("error", [217, 48, 37, 255], [242, 139, 130, 255]),
        ("info", [26, 115, 232, 255], [138, 180, 248, 255]),
    ];
    let tpl = params
        .get("template")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let tooltip = params.get("scene").and_then(|v| v.as_str()) != Some("comment");
    let pick = |name: &str| {
        NAMES
            .iter()
            .find(|(n, _, _)| *n == name)
            .map(|(_, c, t)| if tooltip { *t } else { *c })
    };
    let mut problems = Vec::new();
    let mut from = 0;
    while let Some(i) = tpl[from..].find("$[").map(|i| i + from) {
        let spec_at = i + 2;
        let Some(len) = tpl[spec_at..].find(']') else {
            break;
        };
        let spec = &tpl[spec_at..spec_at + len];
        let hex_ok = spec.strip_prefix('#').is_some_and(|h| {
            matches!(h.len(), 3 | 6 | 8) && h.chars().all(|c| c.is_ascii_hexdigit())
        });
        if !hex_ok && pick(spec).is_none() {
            problems.push(json!({
                "start": spec_at, "end": spec_at + len,
                "message": format!("当前主题没有颜色「{spec}」，按正文色显示"),
            }));
        }
        from = spec_at + len;
    }
    let sample_id = params.get("sample").and_then(|v| v.as_str());
    // 离线不报未知样例（设置端只发回包里列出的 id），退回缺省样例。
    let preset = MOCK_SAMPLES
        .iter()
        .find(|s| sample_id.is_some_and(|id| s.id == id))
        .unwrap_or(&MOCK_SAMPLES[0]);
    let samples: Vec<Value> = MOCK_SAMPLES
        .iter()
        .map(|s| json!({ "id": s.id, "text": s.text, "lang": s.lang }))
        .collect();
    let scene = params.get("scene").and_then(|v| v.as_str()).unwrap_or("");
    let (text, runs) = if scene == "label" {
        // 段名多是字面文字：原样回显（去掉 `$[…]{` 与配对的 `}` 太费事，离线不求这个）。
        (
            tpl.to_string(),
            json!([{ "start": 0, "end": tpl.len(), "rgba": pick("accent_text") }]),
        )
    } else if tooltip {
        (
            "你：nǐ\n好：hǎo/hào".to_string(),
            json!([{ "start": 6, "end": 9, "rgba": pick("error") }]),
        )
    } else {
        let (t, filled, any) = preset.eval(tpl);
        let t = if any && !filled {
            String::new()
        } else {
            t.trim().to_string()
        };
        let len = t.len();
        (
            t,
            json!([{ "start": 0, "end": len, "rgba": pick("accent_text") }]),
        )
    };
    let runs = if tpl.contains("$[") { runs } else { json!([]) };
    let runs = &runs;
    let swatches: serde_json::Map<String, Value> = params
        .get("swatches")
        .and_then(|v| v.as_array())
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .map(|n| {
            (
                n.to_string(),
                json!(pick(n).unwrap_or([150, 150, 150, 255])),
            )
        })
        .collect();
    json!({
        "candidate": preset.text,
        "sample": preset.id,
        "samples": samples,
        "text": text,
        "fg": if tooltip { [255, 255, 255, 255] } else { [150, 150, 150, 255] },
        "bg": if tooltip { [60, 60, 60, 240] } else { [255, 255, 255, 255] },
        "runs": runs,
        "selected": if tooltip { Value::Null } else {
            json!({ "fg": [30, 30, 30, 255], "bg": [235, 242, 254, 255], "runs": runs })
        },
        "problems": problems,
        "swatches": swatches,
    })
}

/// `dict.systemStats` 的 mock：码表数字取自默认五笔 86 的实测，拼音取自白霜拼音；混输把
/// 两者并排放进 `members`（形状同 core `wind_coordinator::dict_stats_api`）。
fn mock_system_stats(params: &Value) -> Value {
    let id = params.get("schemaId").and_then(Value::as_str).unwrap_or("");
    let codetable = |id: &str, name: &str| {
        json!({
            "schemaId": id, "schemaName": name, "engineType": "codetable",
            "cached": false, "elapsedMs": 98, "computedAtMs": 1_792_500_000_000u64,
            "layers": [
                { "id": "wubi86_main", "label": "极点五笔主词库", "kind": "main", "enabled": true,
                  "failed": false, "entries": 88526, "chars": 25863, "words": 62641, "other": 22 },
                { "id": "wubi86_extra", "label": "扩展词库", "kind": "extra", "enabled": true,
                  "failed": false, "entries": 1843, "chars": 38, "words": 1789, "other": 16 },
                { "id": "wubi86_emoji", "label": "Emoji 表情", "kind": "extra", "enabled": true,
                  "failed": false, "entries": 270, "chars": 0, "words": 0, "other": 270 },
                { "id": "wubi86_xzqy", "label": "行政区域", "kind": "extra", "enabled": false,
                  "failed": false }
            ],
            "total": {
                "entries": 90624, "uniqueChars": 20999, "uniqueWords": 64395,
                "byLen": { "1": 25900, "2": 50247, "3": 5523, "4": 8287, "5+": 359 },
                "other": 308, "multiCodeChars": 4561
            },
            "codeLen": {
                "char": { "1": 50, "2": 655, "3": 5350, "4": 19845 },
                "word": { "3": 2, "4": 64414 }
            },
            "shortCodes": { "levels": { "1": 50, "2": 654, "3": 3748 }, "charsWithShort": 4124 },
            "dup": {
                "groups": 9550, "entries": 21814, "nonFirst": 12264, "max": 41, "maxCode": "cccc",
                "main": { "groups": 8913, "entries": 20294, "max": 13, "maxCode": "wyve" },
                "charFull": {
                    "groups": 2889, "chars": 6402, "max": 12,
                    "top": [
                        { "code": "fpgc", "size": 12, "texts": ["彀", "觳", "嗀", "殼", "瑴", "皼", "瞉", "穀"] },
                        { "code": "ynky", "size": 8, "texts": ["赢", "嬴", "羸", "蠃", "臝", "贏", "驘", "鸁"] }
                    ]
                },
                "top": [
                    { "code": "cccc", "size": 41, "texts": ["又", "双双", "叕", "敠", "品", "众", "森", "鑫"] },
                    { "code": "wyve", "size": 13, "texts": ["食", "俍", "饛", "餦", "餬", "饢", "餵", "餶"] },
                    { "code": "fpgc", "size": 12, "texts": ["彀", "觳", "嗀", "殼", "瑴", "皼", "瞉", "穀"] },
                    { "code": "qtqt", "size": 12, "texts": ["猩猩", "猖獗", "狡猾", "狼狈", "猣", "猫猫"] }
                ]
            },
            "charsets": [
                { "key": "common_han_1", "label": "通规一级", "size": 3500, "missing": 0,
                  "missingChars": [], "staticDup": 66, "dupGroups": 65,
                  "dynRate": 0.000_908, "avgCodeLen": 1.806 },
                { "key": "common_han_12", "label": "通规一二级", "size": 6500, "missing": 11,
                  "missingChars": ["㧐", "㧟", "䏝", "𬉼", "㤘", "𠳐", "䥽", "䁖", "𥻗", "䦃", "㸆"],
                  "staticDup": 230, "dupGroups": 222, "dynRate": 0.001_453, "avgCodeLen": 1.816 },
                { "key": "common_han_123", "label": "通规全表", "size": 8105, "missing": 276,
                  "missingChars": ["㧐", "㧟", "䏝", "𬉼", "㤘", "𠳐", "䥽", "䁖", "𥻗", "䦃", "㸆", "𠙶"], "staticDup": 389, "dupGroups": 372,
                  "dynRate": 0.001_534, "avgCodeLen": 1.816 }
            ],
            "pinyin": null,
            "freqSource": "白霜拼音字表（8105 + 41448）",
            "user": { "userWords": 312, "tempWords": 48 }
        })
    };
    let pinyin = |id: &str, name: &str| {
        json!({
            "schemaId": id, "schemaName": name, "engineType": "pinyin",
            "cached": true, "elapsedMs": 786, "computedAtMs": 1_792_500_000_000u64,
            "layers": [
                { "id": "pinyin_main", "label": "rime_frost", "kind": "main", "enabled": true,
                  "failed": false, "entries": 653953, "chars": 51855, "words": 602061, "other": 37 },
                { "id": "cell_idiom", "label": "成语", "kind": "extra", "enabled": false,
                  "failed": false }
            ],
            "total": {
                "entries": 653779, "uniqueChars": 40596, "uniqueWords": 600210,
                "byLen": { "1": 51855, "2": 124525, "3": 180529, "4": 206379, "5+": 90454 },
                "other": 37, "multiCodeChars": 9042
            },
            "codeLen": null,
            "shortCodes": null,
            "dup": {
                "groups": 41330, "entries": 170133, "nonFirst": 128803, "max": 887, "maxCode": "yi",
                "charFull": null,
                "top": [
                    { "code": "yi", "size": 887, "texts": ["以", "一", "亿", "已", "亦", "易", "矣", "乙"] },
                    { "code": "ji", "size": 764, "texts": ["及", "即", "级", "既", "集", "记", "机", "鸡"] },
                    { "code": "yu", "size": 682, "texts": ["与", "于", "鱼", "於", "欲", "语", "雨", "余"] }
                ]
            },
            "charsets": [
                { "key": "common_han_1", "label": "通规一级", "size": 3500, "missing": 0,
                  "missingChars": [], "staticDup": null, "dupGroups": null,
                  "dynRate": null, "avgCodeLen": null },
                { "key": "common_han_12", "label": "通规一二级", "size": 6500, "missing": 0,
                  "missingChars": [], "staticDup": null, "dupGroups": null,
                  "dynRate": null, "avgCodeLen": null },
                { "key": "common_han_123", "label": "通规全表", "size": 8105, "missing": 0,
                  "missingChars": [], "staticDup": null, "dupGroups": null,
                  "dynRate": null, "avgCodeLen": null }
            ],
            "pinyin": { "syllables": 424, "zeroWeight": 45138 },
            "freqSource": "白霜拼音字表（8105 + 41448）",
            "user": { "userWords": 1203, "tempWords": 17 }
        })
    };
    match id {
        "wubi_mixed" => json!({
            "schemaId": id, "schemaName": "五笔拼音混输", "engineType": "mixed",
            "members": [codetable("wubi86", "五笔 86"), pinyin("pinyin_simp", "全拼·简")]
        }),
        "pinyin_simp" | "double_pinyin" => pinyin(id, "全拼·简"),
        _ => codetable(id, "五笔 86"),
    }
}

/// `comment.library` 的 mock：默认模板与分配取 core 的真实数据文件，按草稿走与 core 同一份
/// 解析（`wind_config::comment_lib`），截图里「跟随」格的落点才可信。当前方案取 `wubi86`。
fn mock_comment_library(params: &Value) -> Value {
    use wind_config::comment_lib::{
        CommentLibrary, SchemaType, SystemComments, TemplateOrigin, UiCommentConfig,
    };
    let system = SystemComments::parse(include_str!("../../WindInput/data/system.comments.toml"))
        .unwrap_or_default();
    let user: UiCommentConfig = params
        .get("comment")
        .and_then(|c| serde_json::from_value(c.clone()).ok())
        .unwrap_or_default();
    let (lib, _) = CommentLibrary::build(&system, &user);
    let type_of = |s: &str| match s {
        "pinyin_simp" => SchemaType::Pinyin,
        "double_pinyin" => SchemaType::Shuangpin,
        "wubi_mixed" => SchemaType::Mixed,
        _ => SchemaType::CodeTable,
    };
    let templates: Vec<Value> = lib
        .templates()
        .map(|(t, o)| {
            let origin = match o {
                TemplateOrigin::Builtin => "builtin",
                TemplateOrigin::User => "user",
                TemplateOrigin::UserOverridesBuiltin => "user_overrides_builtin",
            };
            json!({ "id": t.id, "name": t.name, "text": t.text, "desc": t.desc, "origin": origin })
        })
        .collect();
    json!({
        "templates": templates,
        "system_assign": system.assign,
        "effective": lib.effective_table("wubi86", type_of),
    })
}

/// Mock 模式：返回形状合理的默认值；manifest/config 用内置真实数据，
/// 方案/主题/字体/系统信息给代表性样例，便于离线核对 UI 保真度。
pub(crate) fn mock_reply(method: &str, params: &Value) -> Value {
    match method {
        "system.capabilities" => {
            serde_json::from_str(MOCK_CAPABILITIES).unwrap_or_else(|_| json!({}))
        }
        "config.get" => serde_json::from_str(MOCK_CONFIG).unwrap_or_else(|_| json!({})),
        // ★ 与 `system.info` 的 `customEdition` 相反，这里给的是**健康态**：定制版是一种
        // 正常形态，配置降级是故障。让 mock 默认带一条红色横幅，等于每次开发截图都要
        // 先无视它——而「学会无视警告」正是这条横幅最怕的结局。
        // 要验降级顶栏，把 degraded 改成 true 并填 sections（验完记得改回来）。
        // 刻意是**健康态**：降级是故障态，不该成为开发机上的默认景象（与 `customEdition`
        // 的取舍相反——那个非 null 是因为它是唯一的自查途径，而这个的自查走单元测试）。
        // `unparsable` 仍要给空数组：形态恒定是跨仓契约的一部分，字段缺失与
        // 「这版 core 还没实现」在客户端侧无从区分。
        "config.degradation" => json!({
            "degraded": false, "sections": [], "totalFallback": false, "unparsable": []
        }),
        // 注释词库的可选来源。id 里的 `auto:` 前缀与 core 的 `auto_comment_id` 同源
        // ——本屏靠它把自动派生项与手工项分开，前缀写错的表现是「自动项变成可删的手工项」。
        // 两个 files 一有一无 comment 列：缺列的那份要能看到「缺 comment 列」那行说明。
        "comment.sources" => json!({
            "builtin": [
                { "id": "en_zh", "label": "英汉释义", "rel": "comments/en_zh.txt", "origin": "builtin" },
                { "id": "zh_en", "label": "汉英释义", "rel": "comments/zh_en.txt", "origin": "builtin" }
            ],
            "auto": [
                { "id": "auto:pinyin/rime_frost.dict.yaml", "label": "朗月拼音词库",
                  "rel": "pinyin/rime_frost.dict.yaml", "schemas": ["pinyin_simp"] }
            ],
            "files": [
                { "path": "comments/en.dict.yaml", "label": "简明英汉", "hasComment": true },
                { "path": "comments/emoji.dict.yaml", "label": "Emoji 名称", "hasComment": true },
                { "path": "comments/broken.dict.yaml", "label": "", "hasComment": false }
            ]
        }),
        "comment.library" => mock_comment_library(params),
        // 扩展程序：一个正常的（带选项声明与运行状态）+ 一个清单坏了的，两种行都看得到。
        // 选项声明的形状与 core `wind_hook::options::OptionSpec` 的序列化一致。
        "extensions.inventory" => json!({
            "dir": "C:\\Users\\me\\AppData\\Roaming\\WindInput\\extensions",
            "extensions": [
                { "id": "keysound", "name": "按键音", "want": ["key.detail"],
                  "options": [
                      { "key": "theme", "label": "音色", "type": "choice", "default": "keyboard",
                        "choices": [
                            { "value": "keyboard", "label": "键盘" },
                            { "value": "typewriter", "label": "打字机" },
                            { "value": "piano", "label": "钢琴" },
                            { "value": "marimba", "label": "木琴" },
                            { "value": "custom", "label": "自定义" }
                        ] },
                      { "key": "volume", "label": "音量", "type": "number", "default": 0.6,
                        "min": 0.0, "max": 1.0, "step": 0.05 }
                  ],
                  "status": { "id": "keysound", "state": "running", "restarts": 0, "dropped": 0 } },
                { "id": "broken", "error": "读 extension.toml 失败: 系统找不到指定的文件。" }
            ]
        }),
        // 数据同步：形状同 core `apps/service/src/sync.rs`（状态、设置不含机密、命令回执）。
        "sync.status" => {
            let mut v = json!({
                "installed": true, "enabled": true, "running": true, "phase": "idle",
                "last_ok": 1_795_000_000, "last_error": null, "pending": 2, "conflicts": 2,
                "conflict_paths": ["themes/dark.conflict-laptop-2026-11-23.json", "data/phrases.dict.yaml.conflict-laptop-2026-11-22"],
                "has_secret": true, "joined": true, "has_key": true,
                // 文件同步开着：互通圈锁定（剪贴板卡「加入设备」灰掉、出说明行）
                "key_state": "locked", "circle": "ab12cd",
                "device": "desktop-7f3k", "device_name": "书房台式机", "group": "g-home", "group_name": "家里", "needs_identity": false,
                // 空间占用：本机、Mac、一台已移除的设备；WebDAV 给了已用与剩余。
                "usage": {
                    "computed_at": chrono::Utc::now().timestamp() - 3 * 3600,
                    "total": 12_897_485u64, "blobs": 10_485_760u64, "blobs_unreferenced": 524_288u64,
                    "devices": [
                        { "id": "desktop-7f3k", "learned": 1_258_291u64, "stats": 41_984u64 },
                        { "id": "laptop-old1", "learned": 312_000u64, "stats": 0u64 },
                        { "id": "mac-2m9q", "learned": 760_000u64, "stats": 18_500u64 }
                    ],
                    "other": 20_950u64,
                    "provider": { "used": 3_435_973_837u64, "available": 1_932_735_283u64 }
                }
            });
            let mode = std::env::var("WIND_RPC_MOCK_SYNC").ok();
            let mode = if mock_sync_cleared() {
                Some("unset")
            } else {
                mode.as_deref()
            };
            match mode {
                Some("mass_delete") => {
                    v["phase"] = json!("halted");
                    v["last_error"] = json!(
                        "本机有 25/25 个文件看似被删除，为防误删已暂停。确认无误请点「继续同步」"
                    );
                    v["pending"] = json!(0);
                    v["conflicts"] = json!(0);
                    v["conflict_paths"] = json!([]);
                }
                // 已装未配置：没加入远端、没启用（设备号照常上报）；partial 是向导没走完，留着存储设置与密码。
                Some(m @ ("unset" | "partial")) => {
                    v["enabled"] = json!(false);
                    v["joined"] = json!(false);
                    v["has_secret"] = json!(m == "partial");
                    v["has_key"] = json!(false);
                    v["key_state"] = json!("none");
                    v["circle"] = json!("");
                    v["phase"] = json!("not_configured");
                    v["last_ok"] = json!(null);
                    v["pending"] = json!(0);
                    v["conflicts"] = json!(0);
                    v["conflict_paths"] = json!([]);
                }
                // 更新版本写下的存储类型（降级打开）：报需升级；joined 故意留 true，模拟旧快照，界面仍须只读。
                Some("unknown_backend") => {
                    v["phase"] = json!("error");
                    v["last_error"] =
                        json!("这种存储类型需要更新版本的清风输入法，请升级，或重新配置存储");
                    v["last_ok"] = json!(null);
                    v["pending"] = json!(0);
                    v["conflicts"] = json!(0);
                    v["conflict_paths"] = json!([]);
                }
                // 正在统计空间占用 / 从未统计过。
                Some("usage_busy") => v["usage_busy"] = json!(true),
                Some("usage_never") => {
                    v.as_object_mut().unwrap().remove("usage");
                }
                // 已移除设备在远端仍有学习数据。
                Some("removed_data") => {
                    v["removed_with_data"] = json!(["laptop-old1", "phone-old2"]);
                }
                // 总开关关掉：配置都在，只是没启用。
                Some("disabled") => {
                    v["enabled"] = json!(false);
                    v["running"] = json!(false);
                    v["phase"] = json!("disabled");
                    v["pending"] = json!(0);
                }
                // 撞号：另一台设备在用本机的设备号。
                Some("dup_id") => {
                    v["phase"] = json!("error");
                    v["last_error"] =
                        json!("另一台设备在使用相同设备号（desktop-7f3k），请给本机改号");
                }
                // 刚加入远端，等待确认本机身份；identity_new 的设备号不在名册里（身份选项走列表形态）。
                Some(m @ ("identity" | "identity_new")) => {
                    if m == "identity_new" {
                        v["device"] = json!("desktop-n3w8");
                        v["group"] = json!("desktop-n3w8");
                        v["group_name"] = json!("");
                    }
                    v["needs_identity"] = json!(true);
                    // 桌面号由主机名派生：同号多半是这台重装，默认恢复。
                    v["same_id_default"] = json!("restore");
                    v["last_ok"] = json!(null);
                    v["conflicts"] = json!(0);
                    v["conflict_paths"] = json!([]);
                }
                _ => {}
            }
            // 同步密钥区块：`WIND_RPC_MOCK_KEY_STATE=none|free|circle|locked` 切密钥状态（默认 locked）。
            if let Some(st) = mock_key_state() {
                v["key_state"] = json!(st);
                v["has_key"] = json!(st != "none");
                if st == "none" {
                    v["circle"] = json!("");
                } else if v["circle"].as_str().is_none_or(str::is_empty) {
                    v["circle"] = json!("ab12cd");
                }
            }
            // 互传（开发期开关开着时服务才给）：待确认的可执行文件、进行中、刚结束的各一项。
            if wind_sync_ipc::ANY_FILE {
                v["transfers"] = mock_transfers();
            }
            v
        }
        "sync.getSettings"
            if mock_sync_cleared()
                || std::env::var("WIND_RPC_MOCK_SYNC").as_deref() == Ok("unset") =>
        {
            json!({
            "settings": { "enabled": false, "interval_min": 15 },
            "installed": true, "has_secret": false, "configured": false
            })
        }
        "sync.getSettings"
            if std::env::var("WIND_RPC_MOCK_SYNC").as_deref() == Ok("unknown_backend") =>
        {
            json!({
                "settings": { "enabled": true, "backend": { "type": "unknown" }, "interval_min": 15 },
                "installed": true, "has_secret": true
            })
        }
        "sync.getSettings" => json!({
            "settings": {
                "enabled": true,
                "backend": { "type": "webdav", "url": "https://dav.example.com/dav/", "user": "me" },
                "interval_min": 15,
                "device_name": "书房台式机",
                "clip": { "enabled": true }
            },
            "installed": true, "has_secret": true, "configured": true
        }),
        "sync.setSettings" => {
            set_mock_sync_cleared(false);
            json!({ "ok": true })
        }
        "sync.now" => json!({ "outcome": "requested" }),
        "sync.command" => match params.get("op").and_then(Value::as_str) {
            Some("export_key") => json!({ "key": MOCK_SYNC_KEY }),
            // 指定密钥：与现用相同回 same:true（mock 现用的就是 MOCK_SYNC_KEY）；错误见 `mock_error`。
            Some("set_key") => {
                let same = mock_clean_key(params["args"]["key"].as_str().unwrap_or(""))
                    == mock_clean_key(MOCK_SYNC_KEY);
                json!({ "ok": true, "same": same })
            }
            Some("export_link") => {
                let pass = params["args"]["passphrase"].as_str().unwrap_or("").trim();
                json!({
                    "link": "windinput-sync#eyJ2IjoxLCJiYWNrZW5kIjp7InR5cGUiOiJ3ZWJkYXYifX0",
                    "encrypted": !pass.is_empty()
                })
            }
            Some("clear_config") => {
                set_mock_sync_cleared(true);
                json!({ "ok": true })
            }
            // 解析失败走正常回执（error_code）：`bad` 打头不完整，含 `#e1.` 而没口令要口令，口令 `wrong` 不对。
            Some("inspect_link") => {
                let link = params["args"]["link"].as_str().unwrap_or("").trim();
                let pass = params["args"]["passphrase"].as_str();
                let enc = link.contains("#e1.");
                if link.starts_with("bad") {
                    json!({ "error_code": "broken", "error": "配置文本不完整或已损坏，请重新复制完整内容" })
                } else if enc && pass.is_none() {
                    json!({ "encrypted": true, "error_code": "need_passphrase", "error": "这段配置文本设了口令，请输入口令" })
                } else if enc && pass == Some("wrong") {
                    json!({ "encrypted": true, "error_code": "bad_passphrase", "error": "口令不对" })
                } else {
                    let mut v = json!({
                        "encrypted": enc,
                        "backend": { "type": "webdav", "url": "https://dav.example.com/dav/", "user": "me" },
                        "skip_cert_verify": false
                    });
                    // `reveal` 才带存储密码与同步密钥（同 core）
                    if params["args"]["reveal"].as_bool() == Some(true) {
                        v["secret"] = json!("mock-dav-password");
                        v["key"] = json!(mock_clean_key(MOCK_SYNC_KEY));
                    }
                    v
                }
            }
            // 远端为空时建库回新密钥；已有同步库时报错见 `mock_error`。
            Some("create_key") => {
                let given = params["args"]["key"].as_str().map(str::trim);
                json!({ "ok": true, "key": given.filter(|k| !k.is_empty()).unwrap_or(MOCK_SYNC_KEY) })
            }
            // 剪贴板同步：本地密钥、配对与附近设备（同 `apps/sync` 的回执形状）
            Some("create_key_local") => json!({ "device": "desk-7f3k", "key_check": "mock" }),
            Some("pair_open") => json!({ "code": "482916", "expires_in": 300 }),
            Some("pair_close") => json!({ "ok": true }),
            Some("pair_join") => {
                json!({ "ok": true, "host_device": "laptop-2x9k", "key_check": "mock" })
            }
            Some("clip_peers") => json!({
                "peers": [
                    { "dev": "laptop-2x9k", "key": "laptop-2x9k-1a2b", "text": true, "files": true, "compat": true },
                    { "dev": "tablet-5c1d", "key": "tablet-5c1d-7e8f", "text": true, "files": false, "compat": true },
                    { "dev": "pad-33ab", "key": "pad-33ab-0c0c", "text": false, "files": false, "compat": true },
                    { "dev": "old-box-9z", "key": "old-box-9z-4d4d", "text": false, "files": false, "compat": false }
                ],
                "pairing": [{ "dev": "phone-81ab" }],
                "window": null
            }),
            Some("reset_remote") => {
                // 带了指定密钥就回它（core 同），否则回随机生成的
                let given = params["args"]["key"]
                    .as_str()
                    .filter(|k| !k.trim().is_empty());
                json!({ "ok": true, "key": given.unwrap_or(MOCK_SYNC_RESET_KEY) })
            }
            Some("transfer_list") => mock_transfer_records(),
            Some("transfer_clear") => json!({ "removed": 4 }),
            Some("transfer_send") => json!({ "id": "desk-7f3k-1795000300000-9a9a" }),
            // 设备名册：本组三台（本机、macOS、读不出的）、另一台电脑的组、手机自成一组
            // （配置与主题只在同类设备间同步，core 的组按设备类别分）；remove_device 无状态，只回 ok。
            Some("list_devices") => {
                let now = chrono::Utc::now().timestamp();
                json!({ "devices": [
                    { "id": "desktop-7f3k", "name": "书房台式机", "platform": "windows", "app_version": "0.132.0",
                      "caps": ["files"], "last_seen": now, "is_self": true, "removable": false, "readable": true,
                      "group": "g-home", "group_name": "家里" },
                    { "id": "mac-2m9q", "name": "MacBook Pro", "platform": "macos", "app_version": "0.131.0", "outdated": true,
                      "caps": ["files"], "last_seen": now - 86_400, "is_self": false, "removable": true, "readable": true,
                      "group": "g-home", "group_name": "家里" },
                    { "id": "d-unk", "name": "", "platform": "", "app_version": "",
                      "caps": [], "last_seen": now - 9 * 86_400, "is_self": false, "removable": true, "readable": false,
                      "group": "g-home", "group_name": "家里" },
                    { "id": "desktop-c8x2", "name": "公司电脑", "platform": "windows", "app_version": "0.132.0",
                      "caps": ["files"], "last_seen": now - 3 * 86_400, "is_self": false, "removable": true, "readable": true,
                      "group": "g-work", "group_name": "公司" },
                    { "id": "phone-4h6n", "name": "Pixel 8", "platform": "android", "app_version": "0.132.0",
                      "caps": ["files"], "last_seen": now - 2 * 86_400, "is_self": false, "removable": true, "readable": true,
                      "group": "g-phone", "group_name": "" }
                ] })
            }
            // 新存储（还没人初始化）时 remote_initialized 为 false。
            Some("test_connection") => {
                let fresh = std::env::var("WIND_RPC_MOCK_SYNC").as_deref() == Ok("fresh");
                json!({ "ok": true, "remote_initialized": !fresh, "joined": false })
            }
            _ => json!({ "ok": true }),
        },
        "emoji.tables" => json!({
            "enabled": true,
            "tables": [
                { "id": "emoji_word", "label": "基础 Emoji", "description": "如「开心」→ 😄", "editable": false, "fixed": true, "enabled": true, "count": 4027, "broken": false },
                { "id": "emoji_category", "label": "Emoji 分类词", "description": "如「动物」→ 整组动物 emoji", "editable": false, "fixed": false, "enabled": false, "count": 118, "broken": false },
                { "id": "frost_emoji", "label": "白霜 Emoji", "description": "补充更多词语的 emoji 与符号，如「右箭头」→ ➡️", "editable": false, "fixed": false, "enabled": true, "count": 4694, "broken": false },
                { "id": "frost_greek", "label": "希腊字母", "description": "如「阿尔法」→ alpha α Α", "editable": false, "fixed": false, "enabled": false, "count": 24, "broken": false },
                { "id": "猫猫", "label": "猫猫", "description": "", "editable": true, "fixed": false, "enabled": false, "count": 3, "broken": false }
            ]
        }),
        "emoji.readTable" if !matches!(params["id"].as_str(), None | Some("猫猫")) => json!({
            "readonly": true, "enabled": true, "moduleEnabled": true, "minChars": 2, "maxPerWord": 3,
            "items":[{"word":"阿尔法","symbols":"alpha α Α"},{"word":"贝塔","symbols":"beta β Β"}]
        }),
        "emoji.readTable" => json!({
            "revision":"demo","enabled":false, "minChars":2, "maxPerWord":3,
            "items":[{"word":"测试","symbols":"🔎 📝"},{"word":"一","symbols":"① ⑴ 1️⃣"},{"word":"灵感","symbols":"💡 ✨"}]
        }),
        // 与 core 的 EMOJI_MODULES 同序同默认值，外加一个用户放置的文件。
        "emoji.modules" => json!({
            "userDir": "emoji",
            "modules": [
                { "id": "frost_emoji", "label": "白霜 Emoji", "description": "补充更多词语的 emoji 与符号，如「右箭头」→ ➡️", "file": "emoji/frost_emoji.txt", "user": false, "defaultOn": true },
                { "id": "frost_radicals", "label": "偏旁部首", "description": "如「提手旁」→ 扌", "file": "emoji/frost_others.txt", "user": false, "defaultOn": false },
                { "id": "frost_greek", "label": "希腊字母", "description": "如「阿尔法」→ alpha α Α", "file": "emoji/frost_others.txt", "user": false, "defaultOn": false },
                { "id": "猫猫", "label": "猫猫", "description": "", "file": "emoji/猫猫.txt", "user": true, "editable": true, "defaultOn": false }
            ]
        }),
        "schema.list" => json!([
            { "id": "wubi86", "name": "五笔 86", "engineType": "codetable", "scheme": "",
              "builtin": true, "version": "2.1.0", "description": "标准五笔 86 版码表方案", "author": "王永民" },
            { "id": "wubi98", "name": "五笔 98", "engineType": "codetable", "scheme": "",
              "builtin": true, "version": "1.0.0", "description": "标准五笔 98 版码表方案" },
            { "id": "wubi_mixed", "name": "五笔拼音混输", "engineType": "mixed", "scheme": "",
              "builtin": true, "version": "1.2.0", "description": "五笔 86 + 拼音混合输入" },
            { "id": "pinyin_simp", "name": "全拼·简", "engineType": "pinyin", "scheme": "full",
              "builtin": true, "description": "简体全拼方案" },
            { "id": "double_pinyin", "name": "双拼", "engineType": "pinyin", "scheme": "shuangpin",
              "builtin": false, "version": "0.5.0", "description": "双拼输入方案（布局可在设置中切换）" }
        ]),
        // 当前活跃方案（core 的运行时状态）。取值必须在上面的 schema.list 内，
        // 否则 mock 模式下「当前」徽章会无处落脚。
        "schema.active" => json!({ "id": "wubi86" }),
        // mock 无状态：只回 ok，UI 侧自行更新 active_id（真实 core 才有切换副作用）。
        "schema.setActive" => json!({ "ok": true }),
        // 双拼布局清单：core 侧合并扫描 schemas/shuangpin/*.toml（安装+用户目录）后返回。
        "schema.layouts" => json!([
            { "id": "abc", "name": "智能ABC" },
            { "id": "mspy", "name": "微软双拼" },
            { "id": "sogou", "name": "搜狗双拼" },
            { "id": "xiaohe", "name": "小鹤双拼" },
            { "id": "ziguang", "name": "紫光双拼" },
            { "id": "ziranma", "name": "自然码" }
        ]),
        "theme.list" => json!([
            // 首项 id 必须与 mock config 的 `ui.theme.name` 对得上：对不上时主题下拉选不中
            // 当前值、回落首项，于是「什么都没动」也会写出一个不同的值 ⇒ is_dirty 恒为真。
            { "name": "default", "display_name": "清风·浅", "version": "3.2.1", "builtin": true },
            { "name": "jade", "display_name": "青玉", "version": "3.2.1", "builtin": true },
            { "name": "mono", "display_name": "墨", "version": "1.0.0", "builtin": false }
        ]),
        "theme.delete" => json!({ "ok": true }),
        "appearance.previewTemplate" => mock_preview_template(params),
        "correction.conflictExample" => mock_conflict_example(params),
        // 全局键 → 覆盖它的方案 id（core `schema.overrideSummary`）。
        "schema.overrideSummary" => json!({ "ui.candidate.layout": ["wubi86"] }),
        // 形状同 core `ThemeAccent`。按 mock `theme.list` 的三个主题各给一套，离线也能看
        // 跟随效果：jade 取默认清风·绿真值（亮档主色压白字对比不足，修正路径有活干）；
        // mono 给灰（走低饱和回落默认色那条路）；其余（含缺省）按当前主题 default。
        "theme.accent" => match params.get("name").and_then(Value::as_str) {
            Some("jade") => json!({
                "themeId": "jade",
                "light": { "accent": "#10B981", "accentText": "#059669" },
                "dark": { "accent": "#10B981", "accentText": "#34D399" },
            }),
            Some("mono") => json!({
                "themeId": "mono",
                "light": { "accent": "#555555", "accentText": "#444444" },
                "dark": { "accent": "#AAAAAA", "accentText": "#BBBBBB" },
            }),
            _ => json!({
                "themeId": "default",
                "light": { "accent": "#3B82F6", "accentText": "#2563EB" },
                "dark": { "accent": "#3B82F6", "accentText": "#60A5FA" },
            }),
        },
        "theme.resolved" => json!({
            "themeId": "default", "fontSize": 18, "fontFamily": null, "fontWeight": 0,
            "pagerBarDisplay": "auto", "pageNumberDisplay": "show",
            "langbarText": ["#000000", "#FFFFFF", "#000000", "#FFFFFF"],
        }),
        // 形状与 core `wind-rpc` dispatch 的 `system.fonts` 一致（`family` + `display_name`）。
        "system.fonts" => json!([
            { "family": "Microsoft YaHei", "display_name": "微软雅黑" },
            { "family": "Source Han Sans SC", "display_name": "思源黑体" },
            { "family": "DengXian", "display_name": "等线" }
        ]),
        // ★ `customEdition` 刻意给成非 null：定制版徽章（关于页）在开发机上**永远**渲染不
        // 出来——开发机装的不是定制版，core 那边恒返回 null。mock 是这个分支唯一的自查
        // 途径，与下面词库/统计给非空样例是同一个理由。要看「非定制版」那一态，把这个键
        // 改成 null 或整个删掉即可（两者对 UI 等价，见 `custom_edition_badge`）。
        "system.info" => json!({
            "version": "3.2.1", "platform": "windows", "arch": "x86_64",
            "build": "release", "dataDir": "C:/Users/.../WindInput", "running": true,
            "customEdition": {
                "id": "huma-edition", "name": "虎码定制版",
                "version": "1.2", "baseVersion": "0.119.0"
            }
        }),
        "dict.stats" => json!([]),
        "dict.systemStats" => mock_system_stats(params),
        // 内存诊断（高级 → 性能与诊断 → 内存占用 / 诊断信息对话框）。形状对齐 core wind-webdata `memory_stats_json`：
        // 字段恒在，取不到的给 null / 空数组。数字取靶机量级，拆字表给 0 好看「零项不列」。
        "system.memoryStats" => json!({
            "process": { "bytes": 33_659_290u64, "kind": "private" },
            "schemas": [
                { "id": "wubi86", "type": "CodeTable",
                  "parts": [{ "name": "sentence_index", "bytes": 1_048_576, "allocs": 3 }] },
                { "id": "pinyin", "type": "Pinyin", "parts": [] }
            ],
            "reverseIndex": [{ "schema": "wubi86", "heapBytes": 2_411_724, "imageBytes": 2_411_724 }],
            "userText": [{ "schema": "wubi86", "bytes": 4_404_019, "building": false }],
            "userAssoc": null,
            "singleChar": null,
            "reverseLookup": { "chaiziBytes": 0, "pinyinBytes": 1_258_291, "commentBytes": 0 },
            // 迁移全部完成后运行期不再打开旧库，core 给 null
            "redb": null,
            "dictCache": { "policy": "lock", "budgetBytes": 536_870_912u64, "lockedBytes": 171_966_464u64, "lockFailedBytes": 0, "preloadedBytes": 0, "overBudgetBytes": 0 }
        }),
        "stats.daily" => mock_stats_daily(params),
        // 词库管理离线样例：便于截图核对非空界面（形状对齐 core webdata.rs）。
        // 字符类：覆盖三态的每一档，外加「有逐字覆盖压着」那一行——那是 §7.2 说的
        // 「改了默认判定却没反应」的现成场景，开发时看得见才不会把提示做丢。
        "charset.list" => json!([
            { "key": "emoji", "name": "Emoji 表情", "ranges": [], "memberCount": 1427,
              "order": 10, "default": null, "noFreq": false, "inRare": false,
              "enabled": true, "builtin": false, "overridden": false, "overrideCount": 1204 },
            { "key": "common_han", "name": "常用汉字", "ranges": [], "memberCount": 8104,
              "order": 50, "default": true, "noFreq": false, "inRare": false,
              "enabled": true, "builtin": false, "overridden": false, "overrideCount": 0 },
            { "key": "我的符号", "name": "我不要的符号", "ranges": ["U+2600-U+26FF"],
              "memberCount": 3, "order": 100, "default": false, "noFreq": true,
              "inRare": false, "enabled": true, "builtin": false, "overridden": true,
              "overrideCount": 0 },
            { "key": "表情符号", "name": "表情符号", "ranges": ["U+1F300-U+1FAFF"],
              "memberCount": 0, "order": 900, "default": null, "noFreq": false,
              "inRare": false, "enabled": true, "builtin": true, "overridden": false,
              "overrideCount": 0 },
            { "key": "注音符号", "name": "注音符号", "ranges": ["U+3100-U+312F"],
              "memberCount": 0, "order": 900, "default": null, "noFreq": false,
              "inRare": true, "enabled": false, "builtin": true, "overridden": true,
              "overrideCount": 2 }
        ]),
        "charset.set" | "charset.reset" | "charset.delete" => json!({ "ok": true }),
        "charset.clearRedundant" => json!({ "scanned": 1204, "removed": 1198 }),
        "charset.create" => {
            json!({ "ok": true, "key": params.get("key").cloned().unwrap_or_default() })
        }
        "phrase.list" => json!([
            { "code": "bj", "text": "北京", "position": 0, "weight": 1000, "enabled": true, "isSystem": true },
            { "code": "yx", "text": "example@example.com", "position": 0, "weight": 1000, "enabled": true, "isSystem": true },
            { "code": "dd", "text": "（＾＿＾）", "position": 0, "weight": 1000, "enabled": false, "isSystem": false }
        ]),
        "phrase.listSystem" => json!([
            { "code": "rq", "text": "$date", "weight": 1000, "position": 0, "enabled": true, "isSystem": true, "group": "datetime" },
            { "code": "dd", "text": "（＾＿＾）", "weight": 1000, "position": 0, "enabled": false, "isSystem": true, "group": "symbols" }
        ]),
        "phrase.listUser" => json!({ "items": [
            { "code": "bj", "text": "北京", "weight": 1000, "position": 0, "enabled": true, "isSystem": false },
            { "code": "yx", "text": "example@example.com", "weight": 1000, "position": 0, "enabled": true, "isSystem": false }
        ], "total": 2 }),
        "phrase.export" => {
            json!({ "content": "# WindInput 用户数据文件\nwind_dict:\n  version: 1\n\n--- !phrases\nbj\t北京\t1000\t0\t1\n" })
        }
        "phrase.import" => json!({ "imported": 0, "skipped": 0 }),
        // 短语分发格式预览。夹具覆盖四种行态：普通、命令、遮蔽系统短语，
        // 以及带反斜杠笔误提示的——只给普通条目的话，提示行与遮蔽标注的
        // 渲染路径在 mock 模式下永远走不到。
        "phrase.previewImportText" => json!({
            "title": "示例短语包",
            "entries": [
                { "line": 2, "code": "kx", "text": "(＾▽＾)", "status": "new",
                  "hints": [], "error": null },
                { "line": 3, "code": "jsb", "text": "$CC(\"记事本\", proc.run(\"notepad.exe\"))",
                  "status": "new", "hints": [], "error": null },
                { "line": 4, "code": "yx", "text": "example@example.com",
                  "status": "shadowsSystem", "hints": [], "error": null },
                { "line": 5, "code": "dk", "text": "$CC(\"打开\", open(\"D:notes\"))",
                  "status": "new",
                  "hints": [{ "kind": "controlCharInPath", "func": "open",
                              "message": "open 的路径里出现了换行或制表符，通常是反斜杠只写了一个" }],
                  "error": null }
            ],
            "problems": [],
            "counts": { "new": 3, "existsUser": 0, "shadowsSystem": 1, "skippedLines": 0 },
        }),
        "phrase.importText" => json!({
            "added": 0, "skippedExisting": 0, "shadowedSystem": 0,
            "skippedInvalid": 0, "skippedUnselected": 0,
        }),
        "phrase.resetSystem" => json!({ "ok": true, "changed": 0 }),
        // 快捷输入格式表。夹具刻意覆盖四种状态：普通行、被停用的行（`moveIndex` 为 null，
        // 调序按钮应置灰）、调整过的行（`adjusted` 为真，「恢复此条」才可点）、以及**用户
        // 自己加的行**（`user` 为真，可改模板/可删、但「恢复此条」不可点）。
        // 只给两个类别即可——UI 侧的类别集是从数据里现取的，不写死五个。
        "quick.list" => json!([
            { "kind": "date", "id": "date.cn", "text": "$Y年$M月$D日", "displayPos": 1,
              "moveIndex": 0, "enabled": true, "adjusted": false, "user": false, "sample": "2026年8月17日" },
            { "kind": "date", "id": "date.iso", "text": "$YYYY-$MM-$DD", "displayPos": 2,
              "moveIndex": 1, "enabled": true, "adjusted": true, "user": false, "sample": "2026-08-17" },
            { "kind": "date", "id": "date.basic", "text": "$YYYY$MM$DD", "displayPos": 3,
              "moveIndex": null, "enabled": false, "adjusted": true, "user": false, "sample": "20260817" },
            { "kind": "date", "id": "date.u1", "text": "$Y/$M/$D", "displayPos": 4,
              "moveIndex": 2, "enabled": true, "adjusted": false, "user": true, "sample": "2026/8/17" },
            { "kind": "number", "id": "number.amount", "text": "$AMT", "displayPos": 1,
              "moveIndex": 0, "enabled": true, "adjusted": false, "user": false, "sample": "壹仟贰佰叁拾肆元伍角整" }
        ]),
        "quick.move" | "quick.setEnabled" | "quick.resetEntry" | "quick.resetKind"
        | "quick.setText" | "quick.delete" => json!({ "ok": true }),
        "quick.add" => json!({ "ok": true, "id": "date.u2" }),
        // 变量提示：只给两类、每类两条即可——真值来自 core，这里只让离线预览有东西可显。
        "quick.vars" => json!([
            { "kind": "date", "vars": [
                { "name": "Y", "desc": "年，如 2026" },
                { "name": "LMD", "desc": "农历月日，四月廿九" }
            ]},
            { "kind": "number", "vars": [
                { "name": "AMT", "desc": "金额大写，壹仟贰佰叁拾肆元伍角" }
            ]}
        ]),
        "quick.export" => json!({
            "content": "# WindInput 快捷输入 · 用户设置\n\n[[formats]]\nid = 'date.u1'\nkind = 'date'\ntext = '$Y/$M/$D'\nposition = 0\n\n[[adjust]]\nkind = 'date'\ndisabled = ['date.basic']\n"
        }),
        "quick.previewImport" => {
            json!({ "moved": 1, "disabled": 1, "formats": 1, "skipped": [], "kinds": ["date"] })
        }
        "quick.import" => json!({ "moved": 1, "disabled": 1, "formats": 1, "skipped": [] }),
        "temp.list" => json!([
            { "code": "nihao", "text": "你好", "count": 3 },
            { "code": "women", "text": "我们", "count": 7 }
        ]),
        // 设置页列表走分页版（`{items,total}`）；上面那条裸数组留给全量取用方。
        "temp.listPaged" => json!({ "items": [
            { "code": "nihao", "text": "你好", "count": 3, "lastUsed": 1_758_000_000 },
            { "code": "women", "text": "我们", "count": 7, "lastUsed": 1_750_000_000 }
        ], "total": 2 }),
        "shadow.list" => json!([
            { "code": "wm", "word": "我们", "candId": "c1", "type": "pin", "position": 0 },
            { "code": "nh", "word": "你好", "candId": null, "type": "delete" }
        ]),
        "shadow.listPaged" => json!({ "items": [
            { "code": "wm", "word": "我们", "candId": "c1", "type": "pin", "position": 0 },
            { "code": "nh", "word": "你好", "candId": null, "type": "delete" }
        ], "total": 2 }),
        // 返回撤销条数（与 temp.clear 同形）。
        "shadow.clear" => json!(2),
        "theme.preview" => json!({
            "slug": "test-theme",
            "display_name": "测试主题",
            "name": "测试主题",
            "version": "1.0.0",
            "author": "WindInput"
        }),
        // 主题文本里含哨兵 MOCK_EXISTING 且未 force ⇒ 回同名冲突回执，供覆盖确认链路的
        // 单测使用。真 core 的判据是目录已存在，mock 无文件系统，只能靠哨兵表达这个分支。
        "theme.importFromText" => {
            let force = params
                .get("force")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let text = params
                .get("yaml")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if !force && text.contains("MOCK_EXISTING") {
                json!({
                    "ok": false,
                    "conflict": true,
                    "slug": "test-theme",
                    "display_name": "测试主题",
                    "error": "主题「测试主题」已存在"
                })
            } else {
                json!({
                    "ok": true,
                    "slug": "test-theme",
                    "display_name": "测试主题"
                })
            }
        }
        // 主题包：路径里含 MOCK_EXISTING 视作撞名，与 importFromText 的哨兵同规矩，
        // 于是「撞名转覆盖确认」那条判断在两种来源上能用同一套用例验。
        "theme.previewPackage" => json!({
            "display_name": "测试主题",
            "author": "WindInput",
            "version": "1.0",
            "asset_count": 2,
            "unpacked_bytes": 2097152,
            "has_preview": true
        }),
        "theme.importPackage" => {
            let force = params
                .get("force")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let path = params
                .get("path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("");
            if !force && path.contains("MOCK_EXISTING") {
                json!({
                    "ok": false,
                    "conflict": true,
                    "slug": "test-theme",
                    "display_name": "测试主题",
                    "error": "主题「测试主题」已存在"
                })
            } else {
                // slug 与 importFromText 那条**刻意不同**：两种来源走错方法时，光看
                // 「成功了」是分不出来的（哨兵在两边同样生效），得靠回执认出走的是哪条。
                json!({
                    "ok": true,
                    "slug": "test-theme-pkg",
                    "display_name": "测试主题（包）",
                    "files": ["theme.toml", "assets/bg.png"],
                    "reloaded": false
                })
            }
        }
        "theme.exportPackage" => json!({
            "ok": true,
            "path": params
                .get("path")
                .and_then(serde_json::Value::as_str)
                .unwrap_or("C:\\mock\\theme.wtheme"),
            // 展示名刻意与 importPackage 那条不同:两条路走错时光看「成功了」分不出来,
            // 得靠回执认出走的是哪条(同 importPackage 上方那段的取舍)。
            "display_name": "测试主题（导出）",
            "asset_count": 2,
            "has_preview": true
        }),
        // 形状同 core `wind-webdata::theme_render`。mock 一律内联回传（不落缓存目录），
        // 于是设置端「有 `png` 就不读 `path`」那条路在离线预览里天天有人走。
        "theme.renderPreview" => mock_theme_preview(params),
        "theme.renderPreviews" => json!({
            "items": params
                .get("items")
                .and_then(Value::as_array)
                .map(|a| a.iter().map(mock_theme_preview).collect::<Vec<_>>())
                .unwrap_or_default()
        }),
        "theme.getText" => json!({
            "slug": "default",
            "toml": "base = \"_qingfeng\"\n\n[meta]\nname = \"清风·蓝\"\nversion = \"1.0\"\nauthor = \"清风输入法\"\n"
        }),
        // mockdata 就是「无用户层的系统预置」，正是 getDefaults 的语义，故直接复用。
        // 此前这里返回空对象，Config::from_value({}) 拿不到任何值——mock 模式下
        // 「恢复默认」是静默失效的，点了没反应也没有报错。
        "config.getDefaults" => serde_json::from_str(MOCK_CONFIG).unwrap_or_else(|_| json!({})),
        "schema.references" => {
            json!({})
        }
        // 按方案 id 分流：码表方案返回 dictionaries（含主库 + 三个附加库，
        // 对齐 data/schemas/wubi86.schema.toml）；其余（双拼等）保持布局样例。
        "schema.getConfig" => {
            let id = params.get("id").and_then(|v| v.as_str()).unwrap_or("");
            // 码表族方案（五笔各版，排除混输）返回 dictionaries 样例；"codetable" 为
            // 未来通用码表 id 预留分支（当前 schema.list 未含此 id）。
            let is_codetable_family =
                (id.starts_with("wubi") && id != "wubi_mixed") || id == "codetable";
            // 「跟随全局（值）」的值（core 只读旁路字段，两个分支都带）。
            // auxEnabled/auxMaxPhraseLen/auxDirect 给非默认值（开 / 4 / 开）：拼音族分支下面带了
            // `aux_code.files`，本节会渲染出来，得看得出跟随值不是零值才有目视意义。
            let followed = json!({
                "layout": mock_followed_layout(), "fontFamily": "微软雅黑",
                "auxEnabled": true, "auxMaxPhraseLen": 4, "auxDirect": true
            });
            if is_codetable_family {
                let mut v = json!({
                    "schema": { "id": id, "name": "五笔 86" },
                    "engine": { "type": "codetable" },
                    "followedBehavior": followed,
                    "dictionaries": [
                        { "id": "wubi86_main",  "label": "极点五笔主词库", "description": "含单字与高频词组", "default": true },
                        { "id": "wubi86_extra", "label": "扩展词库", "description": "新词、网络用语、生僻词等", "default_enabled": true },
                        { "id": "wubi86_emoji", "label": "Emoji 表情", "description": "按五笔编码检索 emoji", "default_enabled": true, "enabled": false },
                        { "id": "wubi86_xzqy",  "label": "行政区域", "description": "省市县区等地名词条", "default_enabled": false }
                    ]
                });
                // 套用本会话经 setDictEnabled 记忆的开关，令离线也能验证「保存后重开保留」。
                apply_mock_dict_overrides(id, &mut v);
                v
            } else {
                json!({
                    "engine": { "type": "pinyin", "pinyin": {
                        "scheme": if id == "pinyin_simp" { "full" } else { "shuangpin" },
                        "shuangpin": { "layout": "ziranma" }
                    },
                        // 拼音族有辅助码表（对齐真实方案，如全拼配笔画、双拼配小鹤形码）——
                        // 给个非空 files 让 `has_aux_code_table` 判真，`SettingsSection::AuxCode`
                        // 才在 `WIND_RPC_MOCK=1` 下有得看，不然这一节永远建不出来。
                        "aux_code": { "files": ["aux_code/bihua.txt"] }
                    },
                    // 方案文件自己声明的来源（core 旁路字段，不含 override）。与上面合并后的
                    // `aux_code.files` 相同 ⇒ 「辅助码来源」那一行默认呈现为跟随。
                    "auxCodeBaseFiles": ["aux_code/bihua.txt"],
                    "followedBehavior": followed
                })
            }
        }
        // 辅助码来源的可选项（对齐核心 `schema.auxCodeSources`）：码表方案 + aux_code/*.txt。
        // 名字给中文，下拉与跟随档文字在 `WIND_RPC_MOCK=1` 下才有得看。
        "schema.auxCodeSources" => json!({
            "schemas": [
                { "id": "wubi86", "name": "五笔 86" },
                { "id": "stroke", "name": "笔画", "role": "aux" }
            ],
            "files": [
                { "path": "aux_code/flypy_full.txt", "label": "小鹤" },
                { "path": "aux_code/ZRM-wanxiang.txt", "label": "自然码" },
                { "path": "aux_code/bihua.txt", "label": "笔画" }
            ]
        }),
        "schema.setDictEnabled" => {
            let id = params
                .get("id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let dict_id = params
                .get("dictId")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let enabled = params
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);
            record_mock_dict_override(id, dict_id, enabled);
            json!({ "ok": true, "live": true })
        }
        "sysDict.categories" => mock_sys_dict_categories(params),
        "sysDict.header" => mock_sys_dict_header(params).unwrap_or(Value::Null),
        "sysDict.entries" => mock_sys_dict_entries(params).unwrap_or(Value::Null),
        "schema.saveConfig" => json!({ "ok": true }),
        // 方案页引擎卡绑定方案的取值 / 写入。mock 不模拟各方案的差异：空表 ⇒ 卡片显示配置树
        // 里的值。
        // 方案默认值取 mock 系统预置里对应的类型段（core 的类型内置默认正是它），生效值同默认。
        "schema.getSettings" => {
            let id = params.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let prefix = match id {
                "wubi_mixed" => "mix",
                "pinyin_simp" | "double_pinyin" => "pinyin",
                "english" => "english",
                _ => "codetable",
            };
            let cfg: Value = serde_json::from_str(MOCK_CONFIG).unwrap_or_default();
            let mut flat = serde_json::Map::new();
            if let Some(sec) = cfg.pointer(&format!("/schema/{prefix}")) {
                mock_flatten(&format!("schema.{prefix}"), sec, &mut flat);
            }
            json!({ "id": id, "effective": flat.clone(), "default": flat })
        }
        "schema.setSettings" => json!({ "ok": true }),
        "system.status" => json!({ "running": true }),
        "system.storageStatus" => json!({ "readonly": false, "issues": [] }),
        // 外部编辑：文件名照参数推出来（方案域给 schemaId + kind）；路径里带 `bad` 的结束时报坏行，
        // 供离线走通「编辑条留着显示问题」那条路。
        "data.beginEdit" => {
            let s = |k: &str| params.get(k).and_then(|v| v.as_str()).unwrap_or("");
            let file = match (s("path"), s("kind")) {
                (p, _) if !p.is_empty() => p.to_string(),
                (_, "words") => format!("{}/user.dict.yaml", s("schemaId")),
                (_, "shadow") => format!("{}/shadow.dict.yaml", s("schemaId")),
                (_, "phrases") => "phrases.dict.yaml".into(),
                (_, "quick_format") => "quick_format.toml".into(),
                (_, "user_dict") => format!("{}/dicts/{}.dict.yaml", s("schemaId"), s("name")),
                (_, "phrase_lib") => format!("phrases/{}.phrases.dict.yaml", s("name")),
                (_, "temp") => format!("{}/temp.dict.yaml", s("schemaId")),
                (_, "freq") => format!("{}/freq.table.yaml", s("schemaId")),
                (_, "charsets") => format!("charsets/{}.yaml", s("key")),
                (_, k) => format!("{k}.yaml"),
            };
            json!({ "path": format!("/mock/data/{file}"), "file": file, "kind": s("kind") })
        }
        "data.endEdit" => {
            let path = params.get("path").and_then(|v| v.as_str()).unwrap_or("");
            if path.contains("bad") {
                json!({ "changed": true, "issues": [{ "path": path, "kind": "bad_lines", "lines": 2 }] })
            } else {
                json!({ "changed": true, "issues": [] })
            }
        }
        "data.editSessions" => json!([]),
        "data.locate" => match params.get("path").and_then(|v| v.as_str()) {
            // 同 core：带 path 时返回数据目录下那个文件（不认识的已由 mock_error 拒掉）
            Some(p) if !p.is_empty() => {
                json!({ "path": format!("/mock/data/{p}"), "exists": false })
            }
            _ => {
                let scoped = params.get("schemaId").is_some();
                json!({ "path": "/mock/data", "exists": scoped, "purgeable": scoped })
            }
        },
        "userdata.purgeSchema" => json!({ "ok": true, "removed": [] }),
        "userDicts.addEntry" => json!({ "ok": true }),
        "userDicts.clear" => json!({ "ok": true, "removed": 2 }),
        "dict.reload" => json!({ "reloaded": ["phrases", "wubi86"] }),
        // 用户分库：每个方案两个，一个开一个关、关的那个带坏行，离线也能看到「已关闭」与问题提示。
        "userDicts.list" => {
            let ds = params
                .get("schemaId")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            json!([
                { "name": "成语", "label": "成语", "enabled": true, "entries": 3,
                  "file": format!("{ds}/dicts/成语.dict.yaml") },
                { "name": "hangye", "label": "行业词", "enabled": false, "entries": 2,
                  "file": format!("{ds}/dicts/hangye.dict.yaml"),
                  "issues": [{ "kind": "bad_lines", "lines": 1 }] }
            ])
        }
        // 短语组：两个随包的（日期时间默认关、不在五笔生效）、一个本地的、一个市场装的（本地改过、
        // 含运行指令、开关与默认不同）。
        "phraseGroups.list" => json!([
            { "id": "datetime", "label": "日期时间", "layer": "builtin", "enabled": false,
              "offSchemas": ["wubi86"], "defaultEnabled": false, "defaultOffSchemas": ["wubi86"],
              "entries": 4, "effects": 0, "file": "phrases/datetime.phrases.toml",
              "modified": false, "shadowsBuiltin": false },
            { "id": "symbols", "label": "符号", "layer": "builtin", "enabled": true,
              "offSchemas": [], "defaultEnabled": true, "defaultOffSchemas": [],
              "entries": 6, "effects": 0, "file": "phrases/symbols.phrases.toml",
              "modified": false, "shadowsBuiltin": false },
            { "id": "my-phrases", "label": "我的短语", "layer": "user", "enabled": true,
              "offSchemas": [], "defaultEnabled": true, "defaultOffSchemas": [],
              "entries": 3, "effects": 0, "file": "data/phrases/my-phrases.phrases.toml",
              "modified": false, "shadowsBuiltin": false },
            { "id": "cmds", "label": "常用命令", "layer": "user", "enabled": false,
              "offSchemas": ["wubi86"], "defaultEnabled": true, "defaultOffSchemas": [],
              "entries": 5, "effects": 2, "file": "data/phrases/cmds.phrases.toml",
              "origin": { "kind": "market", "marketId": "cmds", "version": "1.0",
                          "sha256": "", "url": "https://market.windinput.com/api/v1/packages/cmds/download.wpkg" },
              "modified": true, "shadowsBuiltin": false }
        ]),
        "phraseGroups.preview" => json!({
            "label": "常用命令", "entries": 5, "effects": 2,
            "examples": [
                { "code": "ie", "text": "$[open(https://example.com)]", "functions": ["open"] },
                { "code": "sh", "text": "$[proc.run(calc)]", "functions": ["proc.run"] }
            ]
        }),
        "phraseGroups.import" => json!({
            "id": params.get("id").and_then(|v| v.as_str()).unwrap_or("new-set"),
            "entries": 5
        }),
        "phraseGroups.update" => json!({ "entries": 5 }),
        // 用户短语分库：一个启用的、一个停用且在五笔不生效的。
        "phraseLibs.list" => json!([
            { "name": "工作", "enabled": true, "offSchemas": [], "entries": 2,
              "file": "phrases/工作.phrases.dict.yaml", "broken": false },
            { "name": "邮箱", "enabled": false, "offSchemas": ["wubi86"], "entries": 1,
              "file": "phrases/邮箱.phrases.dict.yaml", "broken": false }
        ]),
        "phraseLibs.defaults" => json!({ "enabled": true, "offSchemas": ["pinyin"] }),
        "phraseLibs.entries" => json!({ "items": [
            { "code": "gs", "text": "公司地址", "weight": 1800, "position": 0, "enabled": true, "isSystem": false },
            { "code": "yx", "text": "me@example.com", "weight": 1700, "position": 0, "enabled": false, "isSystem": false }
        ], "total": 2 }),
        "phraseLibs.create"
        | "phraseLibs.rename"
        | "phraseLibs.delete"
        | "phraseLibs.setEnabled"
        | "phraseLibs.setScope"
        | "phraseLibs.add"
        | "phraseLibs.update"
        | "phraseLibs.remove"
        | "phraseLibs.setEntryEnabled"
        | "phraseLibs.clear" => json!({ "ok": true }),
        "phraseGroups.setEnabled"
        | "phraseGroups.setScope"
        | "phraseGroups.reset"
        | "phraseGroups.delete" => json!({ "ok": true }),
        "userDicts.entries" => json!({ "items": [
            { "code": "yzwg", "text": "一针见血", "weight": 0, "enabled": true },
            { "code": "ggtt", "text": "一五一十", "weight": 0, "enabled": true }
        ], "total": 2 }),
        "userDicts.removeEntry" => json!({ "ok": true, "removed": true }),
        "userDicts.create" => {
            let s = |k: &str| params.get(k).and_then(|v| v.as_str()).unwrap_or("");
            json!({ "ok": true, "file": format!("{}/dicts/{}.dict.yaml", s("schemaId"), s("name")) })
        }
        "userDicts.rename" | "userDicts.delete" => json!({ "ok": true }),
        "userDicts.importAs" => json!({
            "ok": true, "imported": 2, "skipped": 0, "format": "rime", "rejected": 0
        }),
        "userDicts.setEnabled" => json!({ "ok": true, "live": true }),
        "stats.summary" => mock_stats_summary(params),
        // 有他机统计的设备号；含一台名册里没有的（显示「已移除的设备」）。
        "stats.devices" => json!(["desktop-c8x2", "mac-2m9q", "gone-1x2y"]),
        "stats.clear" => json!({ "ok": true }),
        "stats.pruneBefore" => json!({ "count": 0, "before": "" }),
        "dict.listPaged" => json!({ "items": [
            { "code": "aaaa", "text": "工", "weight": 0 },
            { "code": "ggkg", "text": "王中", "weight": 5 },
            { "code": "wghg", "text": "程序", "weight": 3 }
        ], "total": 3 }),
        // lastUsed 为 unix 秒（与真实 core 返回同形态，前端格式化为本地时间显示）。
        "freq.listPaged" => json!({ "items": [
            { "code": "nihao", "text": "你好", "count": 12, "lastUsed": 1_782_050_000i64 },
            { "code": "women", "text": "我们", "count": 5, "lastUsed": 1_781_900_000i64 }
        ], "total": 2 }),
        "dict.search" => json!([
            { "code": "aaaa", "text": "工", "weight": 0 }
        ]),
        // 加词自动出码：与批量出码同一套占位规则（每字一个字母、BMP 外字符出不了码），
        // 而不是恒定的 "aaaa"——离线演示时词条一变编码就跟着变，才看得出"自动"这回事，
        // 也才有一条能离线复现的「出不了码」分支（见 `mock_word_code`）。
        "dict.encode" => json!(mock_word_code(
            params
                .get("text")
                .and_then(|v| v.as_str())
                .unwrap_or_default()
        )),
        // 批量出码（纯词列表导入）。契约要害是 **codes 与 texts 同序等长**，
        // 出不了码回空串而非省略——客户端靠下标把码配回词。mock 用「BMP 外的生僻字
        // 出不了码」来复现真实的部分失败，好让 UI 那条跳过分支也能离线验证。
        "dict.encodeWords" => {
            let codes: Vec<Value> = params
                .get("texts")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .map(|t| json!(mock_word_code(t.as_str().unwrap_or(""))))
                        .collect()
                })
                .unwrap_or_default();
            json!({ "codes": codes })
        }
        // 词库多段导入导出（sections 契约,形状对齐 core webdata.rs）。
        "dict.export" => {
            json!({ "content": "# WindInput 用户数据文件\nwind_dict:\n  version: 1\n  sections:\n    words:\n      columns: [code, text, weight, count]\n    shadow:\n      columns: [action, code, word, position, cand_id]\n\n--- !words\naaaa\t工\t0\t3\n\n--- !shadow\npin\tggkg\t王中\t0\t\n" })
        }
        // 目标是拼音方案时给出**带准入契约计数**的样例，否则维持原来的码表样例。
        // 两种形状都要能离线看到：那一行「音节分隔」的二选一只在拼音下出现，
        // 只留码表样例的话，mock 模式下它永远不显示、等于没法验。
        "dict.import" if mock_target_is_pinyin(params) => json!({ "sections": [
            { "key": "userWords", "added": 8, "updated": 0, "unchanged": 0, "skipped": 3,
              "rejected": 2, "boundaryFilled": 5, "boundaryAmbiguous": 1,
              "noBoundary": 0, "boundarySkipped": 1 }
        ] }),
        "dict.import" => json!({ "sections": [
            { "key": "userWords", "added": 1, "updated": 0, "unchanged": 0, "skipped": 0 },
            { "key": "shadow", "imported": 1, "skipped": 0 }
        ] }),
        "dict.previewImport" if mock_target_is_pinyin(params) => json!({
            "format": "rime", "compatible": true,
            "sourceSchema": "", "sourceEngine": "", "targetEngine": "pinyin",
            "sections": [
                { "key": "userWords", "count": 10, "willAdd": 8, "willUpdate": 0, "unchanged": 0,
                  "skipped": 2, "samples": ["你好"],
                  "rejected": 2, "rejectedSamples": ["wgkq 工", "aaaa 田"],
                  "boundaryFilled": 5, "boundaryAmbiguous": 1, "noBoundary": 0 }
            ] }),
        "dict.previewImport" => json!({ "format": "winddict", "compatible": true,
            "sourceSchema": "wubi86", "sourceEngine": "codetable", "targetEngine": "codetable",
            "sections": [
                { "key": "userWords", "count": 1, "willAdd": 1, "willUpdate": 0, "unchanged": 0, "skipped": 0, "samples": ["工"] },
                { "key": "shadow", "count": 1, "skipped": 0 }
            ] }),
        // 方案包导入导出（v2 契约：零层级条目名 + 可选 package 元信息）。
        "scheme.exportPackage" => {
            json!({ "path": "C:/tmp/demo.zip", "packed": ["demo.schema.toml"], "systemRefs": [], "missing": [] })
        }
        // 无 `title` / `description`：**无说明形**（旧包 / 生成端没填），确认对话框
        // 顶部整块不占位。有说明形由下面的信封样例覆盖。
        "scheme.previewImport" => json!({
            "package": {
                "package": { "app_version": "0.0.0", "platform": "windows", "created_at": "2026-07-13T00:00:00+08:00" },
                "schema": { "id": "demo", "version": "1.0" },
                "refs": { "system": [], "missing": [] }
            },
            "willAdd": ["demo.schema.toml"], "conflicts": [], "systemRefs": [], "missing": []
        }),
        "scheme.importPackage" => {
            json!({ "imported": ["demo.schema.toml"], "conflicts": [], "schemaIds": ["demo"] })
        }
        // 文本信封（§3.4）。响应形状与 zip 两法一致；这里刻意带上 configPatch，
        // 让「将修改的配置」区块（含 Map 条目显示键）离线也能核对。
        //
        // 说明（§2.3）刻意给**两级且取值不同**：顶层 title/description 是包级说明，
        // configPatch.info 是那段片段自己的说明。取一样的值就分不清 UI 是各显各的
        // 还是有一处串了源——两级说的不是同一件事，合并即错。
        "scheme.previewImportText" => {
            let mut v = json!({
                "package": {
                    "package": { "app_version": "0.0.0", "platform": "windows", "created_at": "2026-08-19T00:00:00+08:00" },
                    "schema": { "id": "kf", "version": "1.00.0" },
                    "refs": { "system": [], "missing": [] }
                },
                "title": "快符方案",
                "description": "分号引导的符号表，含常用标点与配对符号。\n随包附带一份按键功能配置。",
                "willAdd": ["kf.schema.toml", "flypy/12_kf.dict.yaml"], "conflicts": [], "systemRefs": [], "missing": [],
                "configPatch": {
                    "text": "[keys.key_actions]\nbacktick = \"quick_input\"\n",
                    "ok": true,
                    "entries": [
                        { "key": "keys.key_actions", "mapEntry": "backtick", "next": "quick_input" }
                    ],
                    "info": {
                        "title": "快符引导键",
                        "description": "把反引号设为快捷输入引导键。"
                    }
                }
            });
            if mock_wants_long_info(params) {
                v["configPatch"]["info"] = mock_limit_info();
                v["title"] = mock_limit_info()["title"].clone();
                v["description"] = mock_limit_info()["description"].clone();
            }
            v
        }
        "scheme.importText" => {
            json!({ "imported": ["kf.schema.toml", "flypy/12_kf.dict.yaml"], "conflicts": [], "schemaIds": ["kf"] })
        }
        // 删除方案:级联清理结果(deleted/keptShared 供 toast 汇总)。
        "schema.delete" => json!({
            "ok": true,
            "deleted": ["demo.schema.toml", "demo/d.dict.yaml"],
            "keptShared": [],
            "schemaIds": ["demo"]
        }),
        // 配置片段导入（core 契约：previewPatch 只读逐条校验，current 缺席=未设置；
        // applyPatch 全部合法才落盘，逐键错误时整体为 RPC error）。
        // Map 键（key_actions）刻意给一条：预览逐**条目**报告、显示键为
        // `父键[条目名]`，且 written 回传的是合并后的整表（§2.2 / §2.3）。
        // `info` = 片段 `[package]` 段的说明（§2.3）；两字段都缺省时 core 不发它，
        // 那一形由 `scheme.previewImport`（纯方案包，无说明）覆盖。
        "config.previewPatch" => {
            let mut v = json!({
                "ok": true,
                "entries": [
                    { "key": "ui.candidate.per_page", "current": 5, "next": 9 },
                    { "key": "input.initial_mode", "next": "chinese" },
                    { "key": "keys.key_actions", "mapEntry": "backtick", "next": "quick_input" }
                ],
                "info": {
                    "title": "九候选 + 默认中文",
                    "description": "把候选栏调成每页九个，并把启动模式设为中文。\n反引号设为快捷输入引导键。"
                }
            });
            if mock_wants_long_info(params) {
                v["info"] = mock_limit_info();
            }
            v
        }
        // written = 落盘后的最终键值：Map 父键带的是合并结果整表（片段只写了
        // backtick，semicolon 是用户原有条目），客户端拼不出来，必须由 core 回传。
        "config.applyPatch" => json!({
            "ok": true, "applied": 3, "needsRestart": false,
            "written": [
                { "key": "ui.candidate.per_page", "value": 9 },
                { "key": "input.initial_mode", "value": "chinese" },
                { "key": "keys.key_actions",
                  "value": { "semicolon": "temp_pinyin", "backtick": "quick_input" } }
            ]
        }),
        // 整机备份（P4 契约）。
        "backup.create" | "backup.inspect" => json!({
            "path": "C:/tmp/backup.zip",
            "sections": { "config": 1, "dict": 1, "phrase": 1 },
            "manifest": { "format": "windinput-bundle", "kind": "backup", "spec_version": 1,
                          "app_version": "0.0.0", "platform": "windows", "created_at": "2026-07-13T00:00:00+08:00",
                          "contents": [
                              { "type": "config", "path": "config/config.toml", "meta": null },
                              { "type": "dict", "path": "userdata/user_words/wb.wdict", "meta": { "schema": "wb" } },
                              { "type": "phrase", "path": "userdata/phrases.wdict", "meta": null }
                          ] }
        }),
        "backup.reset" => json!({
            "path": params["path"],
            "removed": ["config/config.toml", "userdata/user_words/wb.wdict"],
            "skipped": [],
            "syncCleared": true
        }),
        "backup.restore" => json!({
            "restored": ["config/config.toml", "userdata/user_words/wb.wdict"],
            "conflicts": [],
            "schemasTouched": ["wb"],
            "syncRestored": params["includeSync"] == true
        }),
        "shadow.addRule" | "shadow.removeRule" => json!({ "ok": true }),
        m if m.starts_with("compat.") => crate::pages::compat::mock::reply(m, params),
        m if m.starts_with("softkeyboard.") => crate::softkbd_editor::mock::reply(m, params),
        _ => Value::Null,
    }
}
