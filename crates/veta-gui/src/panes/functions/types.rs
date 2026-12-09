//! The Types tab of the function library (#251): the kinds of values a
//! formula works with, their names for `cast`, and examples to insert.

use iced::widget::{button, column, container};
use iced::{Length, Theme};

use super::{FunctionsMessage, INDENT};
use crate::fonts::{bold, text};
use crate::i18n::tr;
use crate::settings::theme::Tokens;

/// A kind of value: its tag (`ST_TYPE_<X>` names it, `…_DESC` describes
/// it), the type names `cast` takes, and examples whose value has it.
pub(super) struct Kind {
    pub tag: &'static str,
    pub names: &'static str,
    pub examples: &'static [&'static str],
}

pub(super) const KINDS: &[Kind] = &[
    Kind {
        tag: "WHOLE",
        names: "int8, int16, int32, int64, uint8, uint16, uint32, uint64",
        examples: &["42", "cast(\"7\", \"int32\")"],
    },
    Kind {
        tag: "DECIMAL",
        names: "float32, float64",
        examples: &["3.14", "cast(1, \"float32\")"],
    },
    Kind {
        tag: "TEXT",
        names: "string",
        examples: &["\"hello\"", "cast(42, \"string\")"],
    },
    Kind {
        tag: "BOOL",
        names: "bool",
        examples: &["true", "2 > 1"],
    },
    Kind {
        tag: "DATE",
        names: "date",
        examples: &["date(2024, 1, 31)", "to_date(\"31/01/2024\", \"%d/%m/%Y\")"],
    },
    Kind {
        tag: "TIMESTAMP",
        names: "timestamp, timestamp[ms], timestamp[us, Europe/Madrid]",
        examples: &["datetime(2024, 1, 31, 9, 30, 0)", "now()"],
    },
    Kind {
        tag: "TIME",
        names: "time[s], time[ms], time[us], time[ns]",
        examples: &["cast(\"09:30:00\", \"time[ms]\")"],
    },
    Kind {
        tag: "DURATION",
        names: "duration[s], duration[ms], duration[us], duration[ns]",
        examples: &["seconds(90)", "hours(2) + minutes(30)"],
    },
    Kind {
        tag: "INTERVAL",
        names: "",
        examples: &["days(3)", "months(1)"],
    },
    Kind {
        tag: "LIST",
        names: "list<int64>, list<string>, …",
        examples: &["list(1, 2, 3)", "split(\"a,b\", \",\")"],
    },
    Kind {
        tag: "STRUCT",
        names: "struct<name: string, age: int64>, …",
        examples: &["struct(\"name\", \"Ana\", \"age\", 30)"],
    },
    Kind {
        tag: "BINARY",
        names: "binary",
        examples: &["cast(\"abc\", \"binary\")"],
    },
    Kind {
        tag: "NULL",
        names: "",
        examples: &["null"],
    },
];

/// Every kind: its name, the names `cast` takes, what it holds, and
/// examples that insert themselves.
pub(super) fn list<'a>(tokens: Tokens) -> iced::widget::Column<'a, FunctionsMessage> {
    let mut list = column![text(tr("ST_TYPE_INTRO")).size(12).color(tokens.muted_text)].spacing(10);
    for kind in KINDS {
        let mut texts =
            column![text(tr(&format!("ST_TYPE_{}_DESC", kind.tag))).size(12)].spacing(2);
        if !kind.names.is_empty() {
            texts = texts.push(text(kind.names).size(12).color(tokens.muted_text));
        }
        for example in kind.examples {
            texts = texts.push(
                button(text(*example).size(12).color(tokens.primary))
                    .padding([1, 4])
                    .style(move |_theme: &Theme, status| {
                        super::super::subtle_button(tokens, status)
                    })
                    .on_press(FunctionsMessage::Insert((*example).to_owned(), 0)),
            );
        }
        list = list.push(
            column![
                text(tr(&format!("ST_TYPE_{}", kind.tag))).font(bold()),
                container(texts).padding(iced::Padding::ZERO.left(INDENT)),
            ]
            .spacing(2)
            .width(Length::Fill),
        );
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;
    use veta_core::arrow::datatypes::Schema;

    /// The type of each example's value, as the grid names it.
    #[test]
    fn examples_have_their_kind() {
        let schema = std::sync::Arc::new(Schema::empty());
        let expected = [
            "WHOLE int64",
            "WHOLE int32",
            "DECIMAL float64",
            "DECIMAL float32",
            "TEXT string",
            "TEXT string",
            "BOOL bool",
            "BOOL bool",
            "DATE date",
            "DATE date",
            "TIMESTAMP timestamp",
            "TIMESTAMP timestamp",
            "TIME time",
            "DURATION duration",
            "DURATION duration",
            "INTERVAL interval",
            "INTERVAL interval",
            "LIST list",
            "LIST list",
            "STRUCT struct",
            "BINARY binary",
            "NULL null",
        ];
        let mut got = Vec::new();
        for kind in KINDS {
            for example in kind.examples {
                let expr = veta_core::expr::parse(example, &schema)
                    .unwrap_or_else(|e| panic!("{example}: {e}"));
                let data_type = expr.data_type(&schema).unwrap();
                let name = veta_core::display::type_name(&data_type);
                let family: String = name
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric())
                    .collect();
                got.push(format!("{} {family}", kind.tag));
            }
        }
        assert_eq!(got, expected);
    }
}
