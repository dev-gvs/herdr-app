/// A foldable line range supplied by an editor highlighter or another source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FoldRange {
    pub start_line: usize,
    pub end_line: usize,
    /// HERDR: the byte column on `start_line` where the fold begins. Folded,
    /// the rest of that line is hidden too and the placeholder sits there, as
    /// IntelliJ folds an import list to `import ...`. `None` keeps the whole
    /// first line visible.
    pub head: Option<usize>,
}

impl FoldRange {
    pub fn new(start_line: usize, end_line: usize) -> Self {
        assert!(
            start_line <= end_line,
            "fold start_line must be <= end_line"
        );
        Self {
            start_line,
            end_line,
            head: None,
        }
    }

    /// HERDR: a fold that begins at byte column `head` of `start_line`.
    pub fn with_head(start_line: usize, end_line: usize, head: usize) -> Self {
        Self {
            head: Some(head),
            ..Self::new(start_line, end_line)
        }
    }
}
