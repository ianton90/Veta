//! Tab and Shift+Tab: between the controls that take typing (the table,
//! the formula bar, a dialog's fields), keeping the one focused in sight.

use iced::advanced::widget::operation::{Focusable, Operation, Outcome, Scrollable, focusable};
use iced::advanced::widget::{Id, operate, operation::scope};
use iced::widget::scrollable::AbsoluteOffset;
use iced::{Rectangle, Vector};

use super::*;

/// Space kept above or below a field scrolled into sight.
const MARGIN: f32 = 12.0;

impl App {
    /// Moves keyboard focus to the next (or previous) control, within the
    /// dialog if one is open, and scrolls it into sight. A cell being
    /// edited is applied first, and focus moves on from the table.
    pub(crate) fn move_focus(&mut self, back: bool) -> Task<Message> {
        let next = Next {
            dialog: self.dialog.is_some(),
            back,
        };
        let step = operate(next.step::<Message>());
        let step = match self.dialog.is_none() && self.edit.is_some() {
            true if self.commit_edit() => iced::widget::operation::focus(GRID_ID).chain(step),
            // Not applied (the value doesn't fit the column): stay.
            true => return Task::none(),
            false => step,
        };
        step.chain(operate(FindFocused {
            next: Some(next),
            bounds: None,
        }))
    }
}

/// Which way focus moves, and whether within the dialog.
#[derive(Clone, Copy)]
struct Next {
    dialog: bool,
    back: bool,
}

impl Next {
    /// Moves focus one control on; from the last one (or the first, going
    /// back) nothing is left focused.
    fn step<T: Send + 'static>(self) -> Box<dyn Operation<T>> {
        match (self.dialog, self.back) {
            (true, false) => Box::new(scope(DIALOG_ID, focusable::focus_next())),
            (true, true) => Box::new(scope(DIALOG_ID, focusable::focus_previous())),
            (false, false) => Box::new(focusable::focus_next()),
            (false, true) => Box::new(focusable::focus_previous()),
        }
    }
}

/// Finds where the focused widget is, then scrolls it into sight. With
/// nothing focused (focus went past the last control), moves on once
/// more, to the first, first.
struct FindFocused {
    next: Option<Next>,
    bounds: Option<Rectangle>,
}

impl<T: Send + 'static> Operation<T> for FindFocused {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        operate(self);
    }

    fn focusable(&mut self, _id: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        if state.is_focused() {
            self.bounds = Some(bounds);
        }
    }

    fn finish(&self) -> Outcome<T> {
        match (self.bounds, self.next) {
            (Some(target), _) => Outcome::Chain(Box::new(Reveal { target })),
            (None, Some(next)) => Outcome::Chain(Box::new(Then {
                first: next.step(),
                then: Some(FindFocused {
                    next: None,
                    bounds: None,
                }),
            })),
            (None, None) => Outcome::None,
        }
    }
}

/// Runs `first`, then `then`.
struct Then<T> {
    first: Box<dyn Operation<T>>,
    then: Option<FindFocused>,
}

impl<T: Send + 'static> Operation<T> for Then<T> {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        self.first.traverse(operate);
    }

    fn container(&mut self, id: Option<&Id>, bounds: Rectangle) {
        self.first.container(id, bounds);
    }

    fn focusable(&mut self, id: Option<&Id>, bounds: Rectangle, state: &mut dyn Focusable) {
        self.first.focusable(id, bounds, state);
    }

    fn finish(&self) -> Outcome<T> {
        match self.first.finish() {
            Outcome::Chain(next) => Outcome::Chain(Box::new(Then {
                first: next,
                then: self.then.as_ref().map(|f| FindFocused {
                    next: f.next,
                    bounds: f.bounds,
                }),
            })),
            _ => match &self.then {
                Some(f) => Outcome::Chain(Box::new(FindFocused {
                    next: f.next,
                    bounds: f.bounds,
                })),
                None => Outcome::None,
            },
        }
    }
}

/// Scrolls every scrollable holding `target` so it is in sight.
struct Reveal {
    target: Rectangle,
}

impl<T: Send + 'static> Operation<T> for Reveal {
    fn traverse(&mut self, operate: &mut dyn FnMut(&mut dyn Operation<T>)) {
        operate(self);
    }

    fn scrollable(
        &mut self,
        _id: Option<&Id>,
        bounds: Rectangle,
        content: Rectangle,
        translation: Vector,
        state: &mut dyn Scrollable,
    ) {
        if let Some(y) = reveal_offset(self.target, bounds, content, translation.y) {
            state.scroll_to(AbsoluteOffset {
                x: None,
                y: Some(y),
            });
        }
    }
}

/// The vertical offset that brings `target` (in the content's layout)
/// into sight in a scrollable showing `bounds` of `content` from `offset`;
/// `None` if it is already in sight or isn't in that content.
fn reveal_offset(
    target: Rectangle,
    bounds: Rectangle,
    content: Rectangle,
    offset: f32,
) -> Option<f32> {
    if !content.contains(target.center()) {
        return None;
    }
    let top = target.y - content.y;
    let bottom = top + target.height;
    if top < offset {
        Some((top - MARGIN).max(0.0))
    } else if bottom > offset + bounds.height {
        Some(bottom - bounds.height + MARGIN)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_out_of_sight_are_scrolled_to() {
        let view = Rectangle::new([0.0, 100.0].into(), [300.0, 200.0].into());
        let content = Rectangle::new([0.0, 100.0].into(), [300.0, 1000.0].into());
        let field = |y: f32| Rectangle::new([10.0, 100.0 + y].into(), [200.0, 30.0].into());
        // In sight: left alone.
        assert_eq!(reveal_offset(field(50.0), view, content, 0.0), None);
        // Below: scrolled up to show it at the bottom.
        assert_eq!(reveal_offset(field(400.0), view, content, 0.0), Some(242.0));
        // Above: scrolled down to show it at the top.
        assert_eq!(
            reveal_offset(field(100.0), view, content, 300.0),
            Some(88.0)
        );
        // Not in this scrollable.
        assert_eq!(reveal_offset(field(2000.0), view, content, 0.0), None);
    }
}
