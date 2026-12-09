//! Split a column into several.

use super::*;
use iced::widget::column;

/// How to split a column, for the pick list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitMode {
    Delimiter,
    Positions,
}

impl std::fmt::Display for SplitMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&tr(match self {
            Self::Delimiter => "ST_DLG_SPLIT_BY_DELIMITER",
            Self::Positions => "ST_DLG_SPLIT_AT_POSITIONS",
        }))
    }
}

/// Which of the columns made to keep, for the pick list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitKeep {
    All,
    One,
}

impl std::fmt::Display for SplitKeep {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&tr(match self {
            Self::All => "ST_DLG_SPLIT_KEEP_ALL",
            Self::One => "ST_DLG_SPLIT_KEEP_ONE",
        }))
    }
}

/// Split a column into several.
#[derive(Debug, Clone)]
pub struct SplitDialog {
    column: String,
    sample: ArrayRef,
    mode: SplitMode,
    delimiter: String,
    parts: String,
    positions: String,
    keep: SplitKeep,
    /// The column to keep (from 1) when `keep` is [`SplitKeep::One`].
    part: String,
    error: Option<String>,
}

#[derive(Debug, Clone)]
pub enum SplitMessage {
    Mode(SplitMode),
    Keep(SplitKeep),
    Part(String),
    Delimiter(String),
    Parts(String),
    Positions(String),
    Apply,
    Cancel,
}

impl SplitDialog {
    /// `sample` (first values of the column) suggests how many parts.
    pub fn new(column: String, sample: ArrayRef, split: Option<&Split>) -> Self {
        let mut dialog = Self {
            column,
            sample,
            mode: SplitMode::Delimiter,
            delimiter: ",".into(),
            parts: String::new(),
            positions: String::new(),
            keep: SplitKeep::All,
            part: "1".into(),
            error: None,
        };
        if let Some(part) = split.and_then(|s| s.keep) {
            dialog.keep = SplitKeep::One;
            dialog.part = part.to_string();
        }
        match split.map(|s| &s.by) {
            Some(SplitBy::Delimiter { delimiter, parts }) => {
                dialog.delimiter = delimiter.clone();
                dialog.parts = parts.to_string();
            }
            Some(SplitBy::Positions(positions)) => {
                dialog.mode = SplitMode::Positions;
                let list: Vec<String> = positions.iter().map(ToString::to_string).collect();
                dialog.positions = list.join(", ");
                dialog.suggest_parts();
            }
            None => dialog.suggest_parts(),
        }
        dialog
    }

    fn suggest_parts(&mut self) {
        self.parts = count_parts(&self.sample, &self.delimiter)
            .max(2)
            .to_string();
    }

    pub fn set_error(&mut self, error: String) {
        self.error = Some(error);
    }

    pub fn update(&mut self, message: SplitMessage) -> Option<Split> {
        self.error = None;
        match message {
            SplitMessage::Mode(mode) => self.mode = mode,
            SplitMessage::Delimiter(d) => {
                self.delimiter = d;
                self.suggest_parts();
            }
            SplitMessage::Parts(p) => self.parts = p,
            SplitMessage::Positions(p) => self.positions = p,
            SplitMessage::Keep(keep) => self.keep = keep,
            SplitMessage::Part(p) => self.part = p,
            SplitMessage::Cancel => {}
            SplitMessage::Apply => {
                let by = match self.mode {
                    SplitMode::Delimiter => match self.parts.trim().parse::<usize>() {
                        Ok(parts) => SplitBy::Delimiter {
                            delimiter: self.delimiter.clone(),
                            parts,
                        },
                        Err(_) => {
                            self.error = Some(tr("ST_DLG_SPLIT_COLUMNS_INVALID"));
                            return None;
                        }
                    },
                    SplitMode::Positions => {
                        let parsed: Result<Vec<usize>, _> = self
                            .positions
                            .split(',')
                            .filter(|p| !p.trim().is_empty())
                            .map(|p| p.trim().parse::<usize>())
                            .collect();
                        match parsed {
                            Ok(positions) => SplitBy::Positions(positions),
                            Err(_) => {
                                self.error = Some(tr("ST_DLG_SPLIT_POSITIONS_INVALID"));
                                return None;
                            }
                        }
                    }
                };
                let keep = match self.keep {
                    SplitKeep::All => None,
                    SplitKeep::One => match self.part.trim().parse::<usize>() {
                        Ok(part) => Some(part),
                        Err(_) => {
                            self.error = Some(tr("ST_DLG_SPLIT_KEEP_INVALID"));
                            return None;
                        }
                    },
                };
                return Some(Split {
                    column: self.column.clone(),
                    by,
                    keep,
                });
            }
        }
        None
    }

    pub fn view(&self, tokens: Tokens) -> Element<'_, SplitMessage> {
        let labelled = |label: &str, control: Element<'static, SplitMessage>| {
            row![text(tr(label)).width(90), control]
                .spacing(12)
                .align_y(Alignment::Center)
        };
        let mut body = column![
            text(tr_with("ST_DLG_SPLIT_TITLE", &[("column", &self.column)])).size(20),
            labelled(
                "ST_DLG_SPLIT_SPLIT",
                pick_list(
                    [SplitMode::Delimiter, SplitMode::Positions],
                    Some(self.mode),
                    SplitMessage::Mode
                )
                .width(Length::Fill)
                .into()
            ),
        ]
        .spacing(14);
        match self.mode {
            SplitMode::Delimiter => {
                body = body.push(labelled(
                    "ST_DLG_SPLIT_DELIMITER",
                    text_input(",", &self.delimiter)
                        .id(NAME_ID)
                        .on_input(SplitMessage::Delimiter)
                        .on_submit(SplitMessage::Apply)
                        .into(),
                ));
                body = body.push(labelled(
                    "ST_DLG_SPLIT_COLUMNS",
                    text_input("2", &self.parts)
                        .on_input(SplitMessage::Parts)
                        .on_submit(SplitMessage::Apply)
                        .width(80)
                        .into(),
                ));
                body = body.push(text(tr("ST_DLG_SPLIT_LAST_KEEPS_REST")).color(tokens.muted_text));
            }
            SplitMode::Positions => {
                body = body.push(labelled(
                    "ST_DLG_SPLIT_POSITIONS",
                    text_input(&tr("ST_DLG_SPLIT_POSITIONS_EXAMPLE"), &self.positions)
                        .id(NAME_ID)
                        .on_input(SplitMessage::Positions)
                        .on_submit(SplitMessage::Apply)
                        .into(),
                ));
                body = body.push(text(tr("ST_DLG_SPLIT_POSITIONS_NOTE")).color(tokens.muted_text));
            }
        }
        let mut keep = row![
            pick_list(
                [SplitKeep::All, SplitKeep::One],
                Some(self.keep),
                SplitMessage::Keep
            )
            .width(Length::Fill)
        ]
        .spacing(8)
        .align_y(Alignment::Center);
        if self.keep == SplitKeep::One {
            keep = keep.push(
                text_input("1", &self.part)
                    .on_input(SplitMessage::Part)
                    .on_submit(SplitMessage::Apply)
                    .width(80),
            );
        }
        body = body.push(labelled("ST_DLG_SPLIT_KEEP", keep.into()));
        if let Some(error) = &self.error {
            body = body.push(text(error).style(iced::widget::text::danger));
        }
        body = body.push(buttons(
            "ST_COMMON_OK",
            SplitMessage::Cancel,
            SplitMessage::Apply,
        ));
        card(body.into(), tokens, 440.0)
    }
}

impl StepDialog for SplitDialog {
    fn update(&mut self, message: StepMessage) -> Option<Vec<Op>> {
        let StepMessage::Split(message) = message else {
            return None;
        };
        SplitDialog::update(self, message).map(|s| {
            vec![Op::Split {
                column: s.column,
                by: s.by,
                keep: s.keep,
            }]
        })
    }

    fn cancels(&self, message: &StepMessage) -> bool {
        matches!(message, StepMessage::Split(SplitMessage::Cancel))
    }

    fn view(&self, tokens: Tokens) -> Element<'_, StepMessage> {
        SplitDialog::view(self, tokens).map(StepMessage::Split)
    }

    fn set_error(&mut self, error: String) -> Option<String> {
        SplitDialog::set_error(self, error);
        None
    }

    #[cfg(test)]
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
