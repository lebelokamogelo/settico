//! Find the best matching visible label after a panel has loaded, without activating it.
use iced::advanced::widget::{
    Id, Operation,
    operation::{Outcome, Scrollable, scrollable},
};
use iced::{Rectangle, Vector};

pub const PANEL: &str = "panel-scroll";
pub struct Find {
    words: Vec<String>,
    top: Option<f32>,
    best: Option<(usize, f32)>,
}
impl Find {
    pub fn new(query: String) -> Self {
        let words = query.split_whitespace().map(str::to_lowercase).collect();
        Self { words, top: None, best: None }
    }
}
impl Operation for Find {
    fn traverse(&mut self, visit: &mut dyn FnMut(&mut dyn Operation)) {
        visit(self)
    }
    fn scrollable(
        &mut self,
        id: Option<&Id>,
        bounds: Rectangle,
        _: Rectangle,
        _: Vector,
        _: &mut dyn Scrollable,
    ) {
        if id == Some(&Id::new(PANEL)) {
            self.top = Some(bounds.y)
        }
    }
    fn text(&mut self, _: Option<&Id>, bounds: Rectangle, text: &str) {
        let Some(top) = self.top else { return };
        let y = bounds.y - top;
        if y < 55.0 {
            return;
        }
        let text = text.to_lowercase();
        let hits = self.words.iter().filter(|w| text.contains(w.as_str())).count();
        if hits == 0 {
            return;
        }
        let rank =
            hits * 4 + usize::from(self.words.contains(&text)) * 2 + usize::from(text.len() < 45);
        if self.best.is_none_or(|(score, _)| rank > score) {
            self.best = Some((rank, y))
        }
    }
    fn finish(&self) -> Outcome<()> {
        let y = self.best.map_or(0.0, |(_, y)| (y - 80.0).max(0.0));
        Outcome::Chain(Box::new(scrollable::scroll_to(
            Id::new(PANEL),
            scrollable::AbsoluteOffset { x: None, y: Some(y) },
        )))
    }
}
