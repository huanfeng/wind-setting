use windui::prelude::*;

#[derive(Clone, Copy)]
pub(super) struct Picker {
    query: Signal<String>,
    page: Signal<usize>,
    total: Signal<usize>,
    count: Signal<String>,
    results: Signal<Vec<Vec<super::palette::Item>>>,
}

const PER_PAGE: usize = 12;
impl Picker {
    pub(super) fn new() -> Self {
        Self {
            query: signal(String::new()),
            page: signal(0),
            total: signal(0),
            count: signal(String::new()),
            results: signal(vec![]),
        }
    }
    pub(super) fn reset(self) {
        self.query.set(String::new());
        self.show(0);
    }
    fn show(self, page: usize) {
        let matches = super::palette::find(&self.query.get());
        let total = matches.len().div_ceil(PER_PAGE);
        let page = page.min(total.saturating_sub(1));
        self.page.set(page);
        self.total.set(total);
        self.count.set(if total == 0 {
            "0 / 0".into()
        } else {
            format!("{} / {total}", page + 1)
        });
        self.results.set(vec![
            matches
                .into_iter()
                .skip(page * PER_PAGE)
                .take(PER_PAGE)
                .collect(),
        ]);
    }
}

pub(super) fn search(ui: super::EmojiUi) -> Element {
    let picker = ui.picker;
    let input =
        Element::text_input(picker.query, "搜索常用符号，如 爱心、箭头、U+1F4A1").weight(1.0);
    let pager = Element::row()
        .visible_when(move || picker.total.get() > 1)
        .cross(Align::Center)
        .spacing(6)
        .child(
            Element::button("‹")
                .small()
                .outline_soft()
                .tooltip("上一页")
                .enabled_when(move || picker.page.get() > 0)
                .on_click(move |_| picker.show(picker.page.get().saturating_sub(1))),
        )
        .child(
            Element::label_signal(picker.count)
                .font_size(12.0)
                .fg_role(Role::TextMuted)
                .max_lines(1),
        )
        .child(
            Element::button("›")
                .small()
                .outline_soft()
                .tooltip("下一页")
                .enabled_when(move || picker.page.get() + 1 < picker.total.get())
                .on_click(move |_| picker.show(picker.page.get() + 1)),
        );
    Element::stack()
        .width_match()
        .child(super::reactive_effect(
            move || picker.query.version(),
            move || picker.show(0),
        ))
        .child(
            Element::row()
                .width_match()
                .cross(Align::Center)
                .spacing(6)
                .child(input)
                .child(
                    crate::widgets::clear_text_button(picker.query)
                        .visible_when(move || picker.query.with(|q| !q.is_empty())),
                )
                .child(pager),
        )
}

pub(super) fn grid(ui: super::EmojiUi) -> Element {
    Element::host_signal(ui.picker.results, move |symbols| {
        let mut row = Element::row().width_match().spacing(6).cross(Align::Center);
        if symbols.is_empty() {
            return row.child(
                Element::label("没有匹配的常用符号，也可以在下方粘贴自定义符号。")
                    .font_size(12.0)
                    .fg_role(Role::TextMuted),
            );
        }
        let n = symbols.len();
        for (glyph, names) in symbols {
            row = row.child(
                Element::button(glyph)
                    .small()
                    .outline_soft()
                    .weight(1.0)
                    .tooltip(names)
                    .on_click(move |_| ui.append(glyph)),
            );
        }
        for _ in n..PER_PAGE {
            row = row.child(Element::leaf().weight(1.0));
        }
        row
    })
    .width_match()
    .height(30)
}
