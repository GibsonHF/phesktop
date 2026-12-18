//! Pure-Rust bounded regex AST and recursive-descent parser for `TextReplace`.

use std::sync::Arc;

pub(super) const MAX_REGEX_GROUPS: usize = 16;
pub(super) const MAX_REGEX_STACK_DEPTH: usize = 1024;

#[derive(Clone, Copy, Debug)]
pub(super) struct RegexFlags {
    pub(super) global: bool,
    pub(super) ignore_case: bool,
    pub(super) multiline: bool,
    pub(super) dot_all: bool,
    pub(super) sticky: bool,
}

#[derive(Clone, Debug)]
pub(super) enum ClassItem {
    Single(char),
    Range(char, char),
    Digit,
    NonDigit,
    Word,
    NonWord,
    Space,
    NonSpace,
}

#[derive(Clone, Debug)]
pub(super) enum RegexAst {
    Empty,
    Seq(Vec<RegexAst>),
    Alt(Vec<RegexAst>),
    Repeat {
        inner: Box<RegexAst>,
        min: usize,
        max: Option<usize>,
        lazy: bool,
    },
    Group {
        index: Option<usize>,
        inner: Box<RegexAst>,
    },
    Literal(char),
    Dot,
    Class {
        negated: bool,
        items: Arc<[ClassItem]>,
    },
    AnchorStart,
    AnchorEnd,
    WordBoundary(bool),
}


pub(super) struct RegexParser {
    pub(super) chars: Vec<char>,
    pub(super) pos: usize,
    pub(super) next_group: usize,
}

impl RegexParser {
    pub(super) fn new(pattern: &str) -> Self {
        Self {
            chars: pattern.chars().collect(),
            pos: 0,
            next_group: 1,
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += 1;
        Some(c)
    }

    pub(super) fn parse_alt(&mut self, depth: usize) -> Option<RegexAst> {
        if depth > 48 {
            return None;
        }
        let mut branches = vec![self.parse_seq(depth + 1)?];
        while self.peek() == Some('|') {
            self.bump();
            branches.push(self.parse_seq(depth + 1)?);
        }
        if branches.len() == 1 {
            branches.pop()
        } else {
            Some(RegexAst::Alt(branches))
        }
    }

    fn parse_seq(&mut self, depth: usize) -> Option<RegexAst> {
        let mut items = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            let atom = self.parse_atom(depth + 1)?;
            let quantified = self.parse_quantifier(atom)?;
            items.push(quantified);
        }
        match items.len() {
            0 => Some(RegexAst::Empty),
            1 => items.pop(),
            _ => Some(RegexAst::Seq(items)),
        }
    }

    fn parse_atom(&mut self, depth: usize) -> Option<RegexAst> {
        let c = self.bump()?;
        match c {
            '.' => Some(RegexAst::Dot),
            '^' => Some(RegexAst::AnchorStart),
            '$' => Some(RegexAst::AnchorEnd),
            '(' => {
                let index = if self.peek() == Some('?') {
                    self.bump();
                    if self.peek() == Some(':') {
                        self.bump();
                        None
                    } else {
                        return None;
                    }
                } else {
                    let id = self.next_group;
                    if id > MAX_REGEX_GROUPS {
                        return None;
                    }
                    self.next_group += 1;
                    Some(id)
                };
                let inner = self.parse_alt(depth + 1)?;
                if self.bump() != Some(')') {
                    return None;
                }
                Some(RegexAst::Group {
                    index,
                    inner: Box::new(inner),
                })
            }
            '[' => self.parse_class(),
            '\\' => self.parse_escape_atom(),
            '*' | '+' | '?' => None,
            other => Some(RegexAst::Literal(other)),
        }
    }

    fn parse_escape_atom(&mut self) -> Option<RegexAst> {
        let esc = self.bump()?;
        match esc {
            'd' => Some(RegexAst::Class {
                negated: false,
                items: Arc::from([ClassItem::Digit]),
            }),
            'D' => Some(RegexAst::Class {
                negated: false,
                items: Arc::from([ClassItem::NonDigit]),
            }),
            'w' => Some(RegexAst::Class {
                negated: false,
                items: Arc::from([ClassItem::Word]),
            }),
            'W' => Some(RegexAst::Class {
                negated: false,
                items: Arc::from([ClassItem::NonWord]),
            }),
            's' => Some(RegexAst::Class {
                negated: false,
                items: Arc::from([ClassItem::Space]),
            }),
            'S' => Some(RegexAst::Class {
                negated: false,
                items: Arc::from([ClassItem::NonSpace]),
            }),
            'b' => Some(RegexAst::WordBoundary(false)),
            'B' => Some(RegexAst::WordBoundary(true)),
            other => self.char_escape(other).map(RegexAst::Literal),
        }
    }

    /// Escapes that stand for one character, read as JavaScript reads them. Escaped letters
    /// and digits this engine cannot honour (back-references, `\p{…}`, `\k<…>`, `\z`) reject
    /// the rule instead of matching the letter itself.
    fn char_escape(&mut self, esc: char) -> Option<char> {
        match esc {
            'n' => Some('\n'),
            'r' => Some('\r'),
            't' => Some('\t'),
            'v' => Some('\u{b}'),
            'f' => Some('\u{c}'),
            '0' if !self.peek().is_some_and(|c| c.is_ascii_digit()) => Some('\0'),
            'x' => self.hex_escape(2),
            'u' if self.peek() == Some('{') => {
                self.bump();
                let mut value = 0u32;
                for digits in 0..=6 {
                    match self.bump()? {
                        '}' if digits > 0 => return char::from_u32(value),
                        c => value = value * 16 + c.to_digit(16)?,
                    }
                }
                None
            }
            'u' => self.hex_escape(4),
            'c' => {
                let letter = self.peek().filter(char::is_ascii_alphabetic)?;
                self.bump();
                char::from_u32(u32::from(letter) % 32)
            }
            c if c.is_ascii_alphanumeric() => None,
            c => Some(c),
        }
    }

    fn hex_escape(&mut self, digits: usize) -> Option<char> {
        let mut value = 0u32;
        for _ in 0..digits {
            value = value * 16 + self.bump()?.to_digit(16)?;
        }
        char::from_u32(value)
    }

    fn parse_class(&mut self) -> Option<RegexAst> {
        let negated = if self.peek() == Some('^') {
            self.bump();
            true
        } else {
            false
        };
        let mut items = Vec::new();
        while let Some(c) = self.bump() {
            if c == ']' && !items.is_empty() {
                return Some(RegexAst::Class {
                    negated,
                    items: Arc::from(items),
                });
            }
            let first = if c == '\\' {
                match self.bump()? {
                    'd' => {
                        items.push(ClassItem::Digit);
                        continue;
                    }
                    'D' => {
                        items.push(ClassItem::NonDigit);
                        continue;
                    }
                    'w' => {
                        items.push(ClassItem::Word);
                        continue;
                    }
                    'W' => {
                        items.push(ClassItem::NonWord);
                        continue;
                    }
                    's' => {
                        items.push(ClassItem::Space);
                        continue;
                    }
                    'S' => {
                        items.push(ClassItem::NonSpace);
                        continue;
                    }
                    'b' => '\u{8}',
                    other => self.char_escape(other)?,
                }
            } else {
                c
            };
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).copied() != Some(']') {
                self.bump();
                let second_raw = self.bump()?;
                let second = if second_raw == '\\' {
                    match self.bump()? {
                        'b' => '\u{8}',
                        other => self.char_escape(other)?,
                    }
                } else {
                    second_raw
                };
                if first <= second {
                    items.push(ClassItem::Range(first, second));
                } else {
                    items.push(ClassItem::Single(first));
                    items.push(ClassItem::Single('-'));
                    items.push(ClassItem::Single(second));
                }
            } else {
                items.push(ClassItem::Single(first));
            }
        }
        None
    }

    fn parse_quantifier(&mut self, atom: RegexAst) -> Option<RegexAst> {
        let (min, max) = match self.peek() {
            Some('*') => {
                self.bump();
                (0, None)
            }
            Some('+') => {
                self.bump();
                (1, None)
            }
            Some('?') => {
                self.bump();
                (0, Some(1))
            }
            Some('{') => {
                let saved = self.pos;
                if let Some(bounds) = self.try_parse_braces() {
                    bounds
                } else {
                    self.pos = saved;
                    return Some(atom);
                }
            }
            _ => return Some(atom),
        };
        let lazy = if self.peek() == Some('?') {
            self.bump();
            true
        } else {
            false
        };
        Some(RegexAst::Repeat {
            inner: Box::new(atom),
            min,
            max,
            lazy,
        })
    }

    fn try_parse_braces(&mut self) -> Option<(usize, Option<usize>)> {
        self.bump()?; // '{'
        let min = self.parse_uint()?;
        match self.peek() {
            Some('}') => {
                self.bump();
                Some((min, Some(min)))
            }
            Some(',') => {
                self.bump();
                if self.peek() == Some('}') {
                    self.bump();
                    Some((min, None))
                } else {
                    let max = self.parse_uint()?;
                    if self.bump() != Some('}') || max < min {
                        return None;
                    }
                    Some((min, Some(max)))
                }
            }
            _ => None,
        }
    }

    fn parse_uint(&mut self) -> Option<usize> {
        let start = self.pos;
        let mut val = 0usize;
        while let Some(c) = self.peek() {
            if let Some(d) = c.to_digit(10) {
                self.bump();
                val = val.checked_mul(10)?.checked_add(d as usize)?;
            } else {
                break;
            }
        }
        if self.pos == start {
            None
        } else {
            Some(val)
        }
    }
}
