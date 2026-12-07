//! Grid text, shaped once and kept while it is on screen.
//!
//! Text is drawn as paragraphs placed by their top-left corner. The software
//! renderer clips and repaints text only by the box it is drawn in, which
//! anchored `fill_text` doesn't give it (decision 104).

use super::*;
use iced::advanced::text::Paragraph as _;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;

type Paragraph = <Renderer as text::Renderer>::Paragraph;

/// Past this many texts, those not drawn in the last frame are dropped.
const KEEP: usize = 4096;

/// Shaped texts by font and size, with the frame that last drew each.
#[derive(Default)]
pub(super) struct TextCache {
    inner: RefCell<Inner>,
}

#[derive(Default)]
struct Inner {
    frame: u64,
    len: usize,
    texts: HashMap<(Font, u32), HashMap<String, (Paragraph, u64)>>,
}

impl fmt::Debug for TextCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TextCache").finish_non_exhaustive()
    }
}

impl TextCache {
    /// Starts a frame, dropping texts the last one didn't draw once there
    /// are many.
    pub(super) fn start_frame(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.frame += 1;
        if inner.len > KEEP {
            let last = inner.frame - 1;
            inner.texts.values_mut().for_each(|texts| {
                texts.retain(|_, (_, used)| *used >= last);
            });
            inner.texts.retain(|_, texts| !texts.is_empty());
            inner.len = inner.texts.values().map(HashMap::len).sum();
        }
    }

    /// The shaped text of `content`, marked as drawn in this frame.
    fn shaped(&self, content: &str, size: f32, font: Font) -> Paragraph {
        let mut inner = self.inner.borrow_mut();
        let inner = &mut *inner;
        let texts = inner.texts.entry((font, size.to_bits())).or_default();
        if let Some((paragraph, used)) = texts.get_mut(content) {
            *used = inner.frame;
            return paragraph.clone();
        }
        let paragraph = Paragraph::with_text(Text {
            content,
            bounds: Size::INFINITE,
            size: Pixels(size),
            line_height: text::LineHeight::default(),
            font,
            align_x: text::Alignment::Left,
            align_y: Vertical::Top,
            shaping: text::Shaping::Advanced,
            wrapping: text::Wrapping::None,
        });
        texts.insert(content.to_owned(), (paragraph.clone(), inner.frame));
        inner.len += 1;
        paragraph
    }

    /// Draws one line of text in `cell`, left or right aligned and centred
    /// vertically, showing only what is inside `clip`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn draw(
        &self,
        renderer: &mut Renderer,
        content: &str,
        cell: Rectangle,
        right: bool,
        size: f32,
        font: Font,
        color: Color,
        clip: Rectangle,
    ) {
        let paragraph = self.shaped(content, size, font);
        let shown = paragraph.min_bounds();
        let x = if right {
            cell.x + cell.width - CELL_PADDING - shown.width
        } else {
            cell.x + CELL_PADDING
        };
        let y = cell.center_y() - shown.height / 2.0;
        renderer.fill_paragraph(&paragraph, Point::new(x, y), color, clip);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl TextCache {
        fn len(&self) -> usize {
            self.inner.borrow().len
        }
    }

    #[test]
    fn keeps_only_texts_on_screen_once_there_are_many() {
        let cache = TextCache::default();
        let font = Font::DEFAULT;
        cache.start_frame();
        let wide = cache.shaped("wide text", 14.0, font).min_bounds();
        assert!(wide.width > cache.shaped("w", 14.0, font).min_bounds().width);
        assert!(wide.height > 0.0);
        // The same text again is shaped once.
        cache.shaped("w", 14.0, font);
        assert_eq!(cache.len(), 2);
        // Another size is another text.
        cache.shaped("w", 12.0, font);
        assert_eq!(cache.len(), 3);

        cache.start_frame();
        for i in 0..KEEP {
            cache.shaped(&i.to_string(), 14.0, font);
        }
        cache.start_frame();
        // Only the last frame's texts are kept.
        assert_eq!(cache.len(), KEEP);
        cache.shaped("w", 14.0, font);
        assert_eq!(cache.len(), KEEP + 1);
        cache.start_frame();
        assert_eq!(cache.len(), 1);
    }
}
