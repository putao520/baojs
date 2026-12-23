//! @trace REQ-PURE-013
//! Source positions. Lines and columns are 1-based; `byte_index` is an offset
//! into the UTF-8 source. Instruction line tables consume `Position::line`.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Position {
    pub line: u32,
    pub column: u32,
    pub byte_index: u32,
}

impl Position {
    pub const fn new(line: u32, column: u32, byte_index: u32) -> Self {
        Self {
            line,
            column,
            byte_index,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub start: Position,
    pub end: Position,
}

impl Span {
    pub const fn new(start: Position, end: Position) -> Self {
        Self { start, end }
    }
}
