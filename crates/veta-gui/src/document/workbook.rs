//! [`Workbook`]: the open documents, in tab order.

use std::fmt;

use super::Document;

/// Stable identifier of an open document. Never reused within a workbook.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct DocumentId(u64);

impl fmt::Display for DocumentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}

/// The open documents, in tab order.
#[derive(Debug, Default)]
pub(crate) struct Workbook {
    documents: Vec<(DocumentId, Document)>,
    next_id: u64,
}

impl Workbook {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Adds a document at the end and returns its id.
    pub(crate) fn add(&mut self, document: Document) -> DocumentId {
        let id = DocumentId(self.next_id);
        self.next_id += 1;
        self.documents.push((id, document));
        id
    }

    /// Removes a document and returns it.
    pub(crate) fn close(&mut self, id: DocumentId) -> Option<Document> {
        let index = self.documents.iter().position(|(i, _)| *i == id)?;
        Some(self.documents.remove(index).1)
    }

    pub(crate) fn get(&self, id: DocumentId) -> Option<&Document> {
        self.documents
            .iter()
            .find(|(i, _)| *i == id)
            .map(|(_, d)| d)
    }

    pub(crate) fn get_mut(&mut self, id: DocumentId) -> Option<&mut Document> {
        self.documents
            .iter_mut()
            .find(|(i, _)| *i == id)
            .map(|(_, d)| d)
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.documents.is_empty()
    }

    /// Documents in tab order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = (DocumentId, &Document)> {
        self.documents.iter().map(|(id, doc)| (*id, doc))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank() -> Document {
        Document::untitled("Untitled".into())
    }

    #[test]
    fn ids_are_unique_and_not_reused() {
        let mut wb = Workbook::new();
        let a = wb.add(blank());
        let b = wb.add(blank());
        assert_ne!(a, b);
        assert!(wb.close(a).is_some());
        let c = wb.add(blank());
        assert_ne!(a, c);
        assert_eq!(wb.iter().map(|(id, _)| id).collect::<Vec<_>>(), [b, c]);
        assert!(wb.close(a).is_none());
    }
}
