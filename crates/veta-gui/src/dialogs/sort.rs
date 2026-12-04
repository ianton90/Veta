//! Sort by one or more columns.

use super::*;
use iced::widget::column;

/// Sort by one or more columns.
#[derive(Debug, Clone, PartialEq)]
pub struct SortDialog {
    columns: Vec<String>,
    keys: Vec<(String, Order)>,
    nulls_first: bool,
}

/// Sort direction, for the pick list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    Ascending,
    Descending,
}

impl std::fmt::Display for Direction {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&tr(match self {
            Self::Ascending => "ST_DLG_SORT_ASCENDING",
            Self::Descending => "ST_DLG_SORT_DESCENDING",
        }))
    }
}

#[derive(Debug, Clone)]
pub enum SortMessage {
    Column(usize, String),
    Direction(usize, Direction),
    Nulls(Nulls),
    Add,
    Remove(usize),
    Apply,
    Cancel,
}

/// Where nulls go, for the pick list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nulls {
    Last,
    First,
}

impl std::fmt::Display for Nulls {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&tr(match self {
            Self::Last => "ST_DLG_SORT_NULLS_LAST",
            Self::First => "ST_DLG_SORT_NULLS_FIRST",
        }))
    }
}

impl SortDialog {
    /// A dialog sorting by `keys`, nulls first or last.
    pub fn new(columns: Vec<String>, keys: Vec<(String, Order)>, nulls_first: bool) -> Self {
        Self {
            columns,
            keys,
            nulls_first,
        }
    }

    /// Handles a message. Returns the sort step on submit.
    pub fn update(&mut self, message: SortMessage) -> Option<Op> {
        match message {
            SortMessage::Column(i, column) => {
                if let Some(key) = self.keys.get_mut(i) {
                    key.0 = column;
                }
            }
            SortMessage::Direction(i, direction) => {
                if let Some(key) = self.keys.get_mut(i) {
                    key.1 = match direction {
                        Direction::Ascending => Order::Asc,
                        Direction::Descending => Order::Desc,
                    };
                }
            }
            SortMessage::Nulls(nulls) => self.nulls_first = nulls == Nulls::First,
            SortMessage::Add => {
                let column = self
                    .columns
                    .iter()
                    .find(|c| !self.keys.iter().any(|k| &k.0 == *c))
                    .or(self.columns.first())
                    .cloned()
                    .unwrap_or_default();
                self.keys.push((column, Order::Asc));
            }
            SortMessage::Remove(i) => {
                if self.keys.len() > 1 && i < self.keys.len() {
                    self.keys.remove(i);
                }
            }
            SortMessage::Cancel => {}
            SortMessage::Apply => {
                return Some(Op::Sort {
                    keys: self.keys.clone(),
                    nulls_first: self.nulls_first,
                });
            }
        }
        None
    }

    pub fn view(&self, tokens: Tokens) -> Element<'_, SortMessage> {
        let mut list = column![].spacing(8);
        for (i, key) in self.keys.iter().enumerate() {
            let direction = match key.1 {
                Order::Asc => Direction::Ascending,
                Order::Desc => Direction::Descending,
            };
            let mut remove = button(text("✕")).style(button::text);
            if self.keys.len() > 1 {
                remove = remove.on_press(SortMessage::Remove(i));
            }
            list = list.push(
                row![
                    text(tr(if i == 0 {
                        "ST_DLG_SORT_BY"
                    } else {
                        "ST_DLG_SORT_THEN_BY"
                    }))
                    .width(60),
                    pick_list(self.columns.clone(), Some(key.0.clone()), move |c| {
                        SortMessage::Column(i, c)
                    })
                    .width(Length::Fill),
                    pick_list(
                        [Direction::Ascending, Direction::Descending],
                        Some(direction),
                        move |d| SortMessage::Direction(i, d)
                    )
                    .width(130),
                    remove,
                ]
                .spacing(8)
                .align_y(Alignment::Center),
            );
        }
        let body = column![
            text(tr("ST_DLG_SORT_TITLE")).size(20),
            list,
            button(text(tr("ST_DLG_SORT_ADD")))
                .style(button::text)
                .on_press(SortMessage::Add),
            pick_list(
                [Nulls::Last, Nulls::First],
                Some(if self.nulls_first {
                    Nulls::First
                } else {
                    Nulls::Last
                }),
                SortMessage::Nulls
            )
            .width(160),
            text(tr("ST_DLG_SORT_NOTE")).color(tokens.muted_text),
            buttons("ST_COMMON_OK", SortMessage::Cancel, SortMessage::Apply),
        ]
        .spacing(14);
        card(body.into(), tokens, 620.0)
    }
}

impl StepDialog for SortDialog {
    fn update(&mut self, message: StepMessage) -> Option<Vec<Op>> {
        let StepMessage::Sort(message) = message else {
            return None;
        };
        SortDialog::update(self, message).map(|op| vec![op])
    }

    fn cancels(&self, message: &StepMessage) -> bool {
        matches!(message, StepMessage::Sort(SortMessage::Cancel))
    }

    fn view(&self, tokens: Tokens) -> Element<'_, StepMessage> {
        SortDialog::view(self, tokens).map(StepMessage::Sort)
    }

    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
