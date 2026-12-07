//! The indentation processor.
use std::collections::VecDeque;

use crate::lexer::{LocatedToken, Token};
use crate::{Context, DMError, Location};

/// Eliminates blank lines and parses and validates indentation, braces, and semicolons.
///
/// After processing, no `Newline`, `Tab`, or `Space` tokens remain.
///
/// It is usually not necessary to construct an `IndentProcessor` manually, since
/// [Parser][crate::Parser] uses it internally.
pub struct IndentProcessor<'ctx, I> {
    context: &'ctx Context,
    inner: I,

    last_input_loc: Location,
    eol_location: Option<Location>,
    output: VecDeque<LocatedToken>,

    // If we're indented, the number of spaces per indent and the number of indents.
    current: Option<(usize, usize)>,
    // The number of spaces/tabs accumulated on the current line. None when not at line head.
    current_spaces: Option<usize>,
    parentheses: usize,
    /// Open `[` and `?[`. Inside them, DreamMaker does not end the statement
    /// at a line break directly after the `[` or directly before a `]`, as
    /// long as the indentation stays the same. A change of indentation still
    /// opens or closes a block.
    brackets: usize,
    /// Whether the last token was `[` or `?[`.
    after_open_bracket: bool,
    eof_yielded: bool,
    /// Indices of output tokens waiting for the next source token's location.
    ///
    /// Doc comments are skipped when finding that token.
    unended: Vec<usize>,
    /// Whether whitespace or a line break came after the last token.
    spaced: bool,
    /// Indentation of the current line, in spaces.
    line_spaces: usize,
    /// Where the current line's first token starts.
    line_start: Location,
    /// Each open `{` written in the source: where its line starts, and that
    /// line's indentation.
    brace_lines: Vec<(Location, usize)>,
    /// The string embeds (`[...]` in a string) being read, innermost last.
    embeds: Vec<Embed>,
    /// A line break inside an embed whose next line's indentation is being
    /// counted.
    embed_break: Option<(Location, usize)>,
    /// Line breaks in the strings being read that DreamMaker accepts only
    /// at some indentation, decided once the end of the string's line and
    /// possibly the next line are known.
    continuations: Vec<Continuation>,
    /// After a string with continuations ends, what decides their
    /// indentation.
    string_end: Option<StringEnd>,
    /// After a string inside another string's embed ends, how many strings
    /// it was inside, until the next token is read.
    nested_string_end: Option<usize>,
}

/// A string embed (`[...]` in a string) being read.
#[derive(Default)]
struct Embed {
    parentheses: usize,
    brackets: usize,
    after_open_bracket: bool,
}

/// A line inside a string embed that continues a list index, after a line
/// break directly after `[` or directly before `]`.
struct Continuation {
    location: Location,
    spaces: usize,
    /// How many strings the line break is inside.
    depth: usize,
}

/// The indentation DreamMaker accepts for continuations.
#[derive(Clone, Copy)]
enum Accepted {
    Exactly(usize),
    /// Deeper than this, before the indentation of a braced block is known.
    Deeper(usize),
    Any,
}

/// What follows the end of a string with continuations, which decides the
/// indentation DreamMaker accepts for them. DreamMaker reads the embed after
/// the token that follows the string, so the continuations must match the
/// indentation that token leaves: the statement's own when a token follows on
/// the same line, or the next line's when the string ends its line.
struct StringEnd {
    /// Where the statement's line starts.
    line_start: Location,
    /// Indentation of the statement's line.
    statement: usize,
    /// One level less than `statement`.
    enclosing: usize,
    /// The indentation decided by the first token after the string on the
    /// same line, if any.
    followed: Option<Accepted>,
    /// Whether the line ended.
    line_ended: bool,
    /// How many preprocessor directives had been read when the string ended.
    directives: usize,
}

impl<'ctx, I> IndentProcessor<'ctx, I>
where
    I: Iterator<Item = LocatedToken>,
{
    pub fn new<J: IntoIterator<Item = LocatedToken, IntoIter = I>>(
        context: &'ctx Context,
        inner: J,
    ) -> Self {
        IndentProcessor {
            context,
            inner: inner.into_iter(),
            last_input_loc: Location::UNKNOWN,
            eol_location: None,
            output: VecDeque::new(),
            current: None,
            current_spaces: None,
            parentheses: 0,
            brackets: 0,
            after_open_bracket: false,
            eof_yielded: false,
            unended: Vec::new(),
            spaced: false,
            line_spaces: 0,
            line_start: Location::UNKNOWN,
            brace_lines: Vec::new(),
            embeds: Vec::new(),
            embed_break: None,
            continuations: Vec::new(),
            string_end: None,
            nested_string_end: None,
        }
    }

    #[inline]
    fn push(&mut self, tok: Token) {
        self.output
            .push_back(LocatedToken::new(self.last_input_loc, tok));
    }

    /// Emits a synthetic indentation token at the end of the previous line.
    ///
    /// The token records the location of the next source token, skipping doc
    /// comments.
    #[inline]
    fn push_eol(&mut self, tok: Token, doc_comment: bool) {
        if doc_comment {
            self.unended.push(self.output.len());
        }
        self.output.push_back(LocatedToken {
            next_source: Some(self.last_input_loc),
            ..LocatedToken::new(self.eol_location.unwrap_or(self.last_input_loc), tok)
        });
    }

    fn real_next(&mut self, mut read: LocatedToken) {
        self.last_input_loc = read.start;
        if read.token.is_whitespace() {
            self.spaced = true;
        } else if !matches!(read.token, Token::DocComment(_)) {
            read.spaced |= std::mem::take(&mut self.spaced);
        }

        if self.embed_line_break(&read) {
            return;
        }
        if !read.token.is_whitespace() {
            self.decide_string_end(&read);
            self.decide_nested_string_end(&read);
        }

        // handle whitespace
        match read.token {
            Token!['\n'] => {
                if let Some(end) = self.string_end.as_mut()
                    && !end.line_ended
                {
                    end.line_ended = true;
                    if self.parentheses > 0 {
                        // The string's line ends inside parentheses, where
                        // DreamMaker accepts any indentation.
                        self.string_end = None;
                        self.continuations.clear();
                    } else if let Some(accepted) = end.followed {
                        self.check_continuations(accepted);
                    }
                }
                if self.parentheses == 0 {
                    self.current_spaces = Some(0);
                }
                // semicolons are placed by the first token on the next line
                if self.eol_location.is_none() {
                    self.eol_location = Some(read.start);
                }
                return;
            },
            Token!['\t'] | Token![' '] => {
                if let Some(spaces) = self.current_spaces.as_mut() {
                    *spaces += 1;
                }
                return;
            },
            _ => {},
        }

        let doc_comment = matches!(read.token, Token::DocComment(_));
        if doc_comment && self.brackets > 0 && self.current_spaces.is_some() {
            // DreamMaker ignores comments, so inside brackets the first token
            // after them decides whether the line continues the statement.
            self.output.push_back(read);
            return;
        }
        if !doc_comment {
            for at in self.unended.drain(..) {
                self.output[at].next_source = Some(read.start);
            }
        }

        // handle pre-existing braces
        if let Token!['{'] | Token!['}'] = read.token {
            self.current_spaces = None
        }

        // handle indentation
        if let Some(spaces) = self.current_spaces.take() {
            self.line_spaces = spaces;
            self.line_start = read.start;
            let (indents, new_indents);
            match self.current {
                None => {
                    indents = 0;
                    if spaces == 0 {
                        new_indents = 0;
                        self.current = None;
                    } else {
                        new_indents = 1;
                        self.current = Some((spaces, 1));
                    }
                },
                Some((spaces_per_indent, indents_)) => {
                    indents = indents_;
                    if spaces == 0 {
                        self.current = None;
                        new_indents = 0;
                    } else {
                        if spaces % spaces_per_indent != 0 {
                            // Register the error, but cross our fingers and
                            // hope that truncating division will approximate
                            // a sane situation.
                            DMError::new(
                                read.start,
                                format!(
                                    "inconsistent indentation: {spaces} % {spaces_per_indent} != 0",
                                ),
                            )
                            .register(self.context)
                        }
                        new_indents = spaces / spaces_per_indent;
                        self.current = Some((spaces_per_indent, new_indents));
                    }
                },
            }

            if indents + 1 == new_indents {
                // single indent
                self.push_eol(Token!['{'], doc_comment);
            } else if indents < new_indents {
                // multiple indent is an error, register it but let it work
                DMError::new(
                    read.start,
                    format!(
                        "inconsistent multiple indentation: {} > 1",
                        new_indents - indents,
                    ),
                )
                .register(self.context);
                for _ in indents..new_indents {
                    self.push_eol(Token!['{'], doc_comment);
                }
            } else if indents == new_indents + 1 {
                // single unindent
                self.push_eol(Token!['}'], doc_comment);
            } else if indents > new_indents {
                // multiple unindent
                for _ in new_indents..indents {
                    self.push_eol(Token!['}'], doc_comment);
                }
            } else if self.brackets == 0
                || !(self.after_open_bracket || matches!(read.token, Token![']']))
            {
                // same indent as before
                self.push_eol(Token![;], doc_comment);
            }
        }

        // handle non-whitespace
        match read.token {
            Token!['{'] => {
                self.current = match self.current {
                    None => Some((1, 1)),
                    Some((x, y)) => Some((x, y + 1)),
                };
            },
            Token!['}'] => {
                self.current = match self.current {
                    None => {
                        DMError::new(read.start, "unmatched right brace").register(self.context);
                        None
                    },
                    Some((_, 1)) => None,
                    Some((x, y)) => Some((x, y - 1)),
                };
            },
            Token::InterpStringBegin(_) => self.embeds.push(Embed::default()),
            Token::InterpStringPart(_) => {
                if let Some(embed) = self.embeds.last_mut() {
                    *embed = Embed::default();
                }
            },
            Token::InterpStringEnd(_) => {
                self.embeds.pop();
                if !self.embeds.is_empty() {
                    self.nested_string_end = Some(self.embeds.len() + 1);
                }
                if self.embeds.is_empty()
                    && !self.continuations.is_empty()
                    && self.string_end.is_none()
                {
                    let statement = self.line_spaces;
                    let per_indent = self.current.map_or(statement, |(per_indent, _)| per_indent);
                    self.string_end = Some(StringEnd {
                        line_start: self.line_start,
                        statement,
                        enclosing: statement.saturating_sub(per_indent),
                        followed: None,
                        line_ended: false,
                        directives: self.context.directives_read(),
                    });
                }
            },
            _ => {},
        }
        if let Some(embed) = self.embeds.last_mut() {
            match read.token {
                Token!['('] => embed.parentheses += 1,
                Token![')'] => embed.parentheses = embed.parentheses.saturating_sub(1),
                Token!['['] | Token![?'['] => embed.brackets += 1,
                Token![']'] => embed.brackets = embed.brackets.saturating_sub(1),
                _ => {},
            }
            if !doc_comment {
                embed.after_open_bracket = matches!(read.token, Token!['['] | Token![?'[']);
            }
        } else {
            match read.token {
                Token!['('] => self.parentheses += 1,
                Token![')'] => self.parentheses = self.parentheses.saturating_sub(1),
                Token!['['] | Token![?'['] => self.brackets += 1,
                Token![']'] => self.brackets = self.brackets.saturating_sub(1),
                Token!['{'] => self.brace_lines.push((self.line_start, self.line_spaces)),
                Token!['}'] => {
                    self.brace_lines.pop();
                },
                _ => {},
            }
            if !doc_comment {
                self.after_open_bracket = matches!(read.token, Token!['['] | Token![?'[']);
            }
        }
        self.eol_location = None;
        self.output.push_back(read);
    }
}

impl<'ctx, I> IndentProcessor<'ctx, I>
where
    I: Iterator<Item = LocatedToken>,
{
    /// Handles whitespace inside a string embed, and the token after a line
    /// break there. Returns whether `read` was consumed.
    ///
    /// DreamMaker accepts a line break in an embed only inside parentheses
    /// opened in the embed (at any indentation) or directly after `[` or
    /// before `]` of a list index opened in the embed (at an indentation
    /// decided by what follows the string, see [`StringEnd`]).
    fn embed_line_break(&mut self, read: &LocatedToken) -> bool {
        let Some(embed) = self.embeds.last() else {
            return false;
        };
        if embed.parentheses > 0 {
            return read.token.is_whitespace();
        }
        match read.token {
            Token!['\n'] => {
                self.embed_break = Some((read.start, 0));
                true
            },
            Token!['\t'] | Token![' '] => {
                if let Some((_, spaces)) = self.embed_break.as_mut() {
                    *spaces += 1;
                }
                true
            },
            Token::DocComment(_) => self.embed_break.is_some(),
            _ => {
                if let Some((location, spaces)) = self.embed_break.take() {
                    if embed.brackets > 0
                        && (embed.after_open_bracket || matches!(read.token, Token![']']))
                    {
                        self.continuations.push(Continuation {
                            location,
                            spaces,
                            depth: self.embeds.len(),
                        });
                    } else {
                        DMError::new(
                            location,
                            "unexpected line break in a string's embedded expression",
                        )
                        .register(self.context);
                    }
                }
                false
            },
        }
    }

    /// Decides the indentation accepted for the continuations of the last
    /// string, given the next token after it, if that decides it.
    fn decide_string_end(&mut self, read: &LocatedToken) {
        let Some(end) = self.string_end.as_mut() else {
            return;
        };
        if !end.line_ended {
            if end.followed.is_none() && !matches!(read.token, Token::DocComment(_)) {
                let parentheses = match read.token {
                    Token!['('] => self.parentheses + 1,
                    Token![')'] => self.parentheses.saturating_sub(1),
                    _ => self.parentheses,
                };
                let per_indent = self.current.map(|(per_indent, _)| per_indent);
                // The braces opened on the statement's line, each of which
                // DreamMaker counts as one more level of indentation.
                let braces_on_line = match self
                    .brace_lines
                    .iter()
                    .filter(|&&(line_start, _)| line_start == end.line_start)
                    .count()
                {
                    0 if self
                        .brace_lines
                        .last()
                        .is_some_and(|&(_, spaces)| spaces == end.statement) =>
                    {
                        1
                    },
                    braces => braces,
                };
                end.followed = Some(match (&read.token, self.brace_lines.last()) {
                    // Still inside parentheses opened before the string.
                    _ if parentheses > 0 => Accepted::Any,
                    (Token!['}'], Some(&(_, brace_line))) if braces_on_line < 2 => {
                        Accepted::Exactly(brace_line)
                    },
                    // A statement written on the line of a braced block's `{`.
                    (token, Some(_)) if braces_on_line > 0 => match per_indent {
                        Some(per_indent) if end.statement > 0 && *token != Token!['}'] => {
                            Accepted::Exactly(end.statement + braces_on_line * per_indent)
                        },
                        _ => Accepted::Deeper(end.statement),
                    },
                    _ => Accepted::Exactly(end.statement),
                });
            }
            return;
        }
        let accepted =
            if !self.brace_lines.is_empty() || self.context.directives_read() != end.directives {
                end.statement
            } else {
                match self.current_spaces {
                    Some(next_line) if next_line < end.statement => end.enclosing,
                    _ => end.statement,
                }
            };
        self.check_continuations(Accepted::Exactly(accepted));
    }

    /// Accepts any indentation for the continuations of a string inside
    /// another string's embed when the token after it leaves it inside
    /// parentheses opened in that embed before it. Otherwise they are decided
    /// with the outermost string's.
    fn decide_nested_string_end(&mut self, read: &LocatedToken) {
        if matches!(read.token, Token::DocComment(_)) {
            return;
        }
        let Some(depth) = self.nested_string_end.take() else {
            return;
        };
        let Some(embed) = self.embeds.last() else {
            return;
        };
        let parentheses = match read.token {
            Token!['('] => embed.parentheses + 1,
            Token![')'] => embed.parentheses.saturating_sub(1),
            _ => embed.parentheses,
        };
        if parentheses > 0 {
            self.continuations
                .retain(|continuation| continuation.depth < depth);
        }
    }

    fn check_continuations(&mut self, accepted: Accepted) {
        self.string_end = None;
        for continuation in self.continuations.drain(..) {
            let fits = match accepted {
                Accepted::Exactly(spaces) => continuation.spaces == spaces,
                Accepted::Deeper(spaces) => continuation.spaces > spaces,
                Accepted::Any => true,
            };
            if !fits {
                DMError::new(
                    continuation.location,
                    "unexpected indentation after a line break in a list index inside a string's embedded expression",
                )
                .register(self.context);
            }
        }
    }
}

impl<'ctx, I> Iterator for IndentProcessor<'ctx, I>
where
    I: Iterator<Item = LocatedToken>,
{
    type Item = LocatedToken;

    fn next(&mut self) -> Option<LocatedToken> {
        loop {
            if !self.unended.is_empty() {
                // Wait for the next source token to fill in pending token locations.
            } else if let Some(token) = self.output.pop_front() {
                return Some(token);
            }
            if let Some(tok) = self.inner.next() {
                self.real_next(tok);
            } else if !self.eof_yielded {
                if let Some(end) = &self.string_end {
                    let accepted = match end.followed {
                        Some(accepted) => accepted,
                        None if self.brace_lines.is_empty()
                            && self.context.directives_read() == end.directives =>
                        {
                            Accepted::Exactly(end.enclosing)
                        },
                        None => Accepted::Exactly(end.statement),
                    };
                    self.check_continuations(accepted);
                }
                self.unended.clear();
                self.push(Token![;]);
                if let Some((_, indents)) = self.current {
                    for _ in 0..indents {
                        self.push(Token!['}']);
                    }
                }
                self.current = None;
                self.eof_yielded = true;
            } else {
                return None;
            }
        }
    }
}
