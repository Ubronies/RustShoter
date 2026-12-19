//! Редактор пометок. Инструменты здесь, модель и растеризатор — в Task 7.
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Tool {
    #[default]
    Arrow,
    Line,
    Pen,
    Marker,
    Rect,
    Ellipse,
    Text,
    Number,
    Blur,
}
pub mod model;
mod render;
pub use render::{draw, text_size};
pub use model::{size_for, Doc, Pt, Shape};
