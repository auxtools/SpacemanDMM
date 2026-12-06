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
    /// Open string embeds (`"...[`), and the brackets open when the outermost
    /// one began.
    embeds: usize,
    brackets_outside_strings: usize,
    /// A line break inside brackets in a string embed with no brackets open
    /// outside the string: where the continuation line starts, and its
    /// indentation. DreamMaker builds it only when the line after the string
    /// is indented at least as far.
    string_continuation: Option<(Location, usize)>,
    eof_yielded: bool,
    /// Indices of output tokens waiting for the next source token's location.
    ///
    /// Doc comments are skipped when finding that token.
    unended: Vec<usize>,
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
            embeds: 0,
            brackets_outside_strings: 0,
            string_continuation: None,
            eof_yielded: false,
            unended: Vec::new(),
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

    fn real_next(&mut self, read: LocatedToken) {
        self.last_input_loc = read.start;

        // handle whitespace
        match read.token {
            Token!['\n'] => {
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

            if self.embeds == 0
                && let Some((at, continued)) = self.string_continuation.take()
                && new_indents < continued
            {
                string_continuation_error(at).register(self.context);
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
            } else if self.embeds > 0 && self.brackets_outside_strings == 0 {
                self.string_continuation = Some((read.start, new_indents));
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
            Token!['('] => {
                self.parentheses += 1;
            },
            Token![')'] => {
                self.parentheses = self.parentheses.saturating_sub(1);
            },
            Token!['['] | Token![?'['] => {
                self.brackets += 1;
            },
            Token![']'] => {
                self.brackets = self.brackets.saturating_sub(1);
            },
            Token::InterpStringBegin(_) => {
                if self.embeds == 0 {
                    self.brackets_outside_strings = self.brackets;
                }
                self.embeds += 1;
            },
            Token::InterpStringEnd(_) => {
                self.embeds = self.embeds.saturating_sub(1);
            },
            _ => {},
        }

        if !doc_comment {
            self.after_open_bracket = matches!(read.token, Token!['['] | Token![?'[']);
        }
        self.eol_location = None;
        self.output.push_back(read);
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
                if let Some((at, continued)) = self.string_continuation.take()
                    && continued > 0
                {
                    string_continuation_error(at).register(self.context);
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

fn string_continuation_error(at: Location) -> DMError {
    DMError::new(
        at,
        "line break in a string's embedded expression: the line after the string must be indented at least as far as this line",
    )
}
