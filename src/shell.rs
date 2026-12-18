//! A small shell lexer. It knows enough of sh and zsh to find the words, the
//! separators, the pipes and the redirections of a command. It runs nothing.

/// One word, with its quotes and backslashes removed.
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    /// The text. `$…`, `${…}`, `$(…)` and `` `…` `` stay as written.
    pub text: String,
    /// How many bytes of `text` come before the first quoted, escaped or
    /// expanded byte. Equal to `text.len()` for a plain word.
    pub plain: usize,
    /// Byte offset of the word in the command.
    pub start: usize,
}

impl Word {
    pub fn is_plain(&self) -> bool {
        self.plain == self.text.len()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Tok {
    Word(Word),
    /// `&&`, `||`, `;`, `&`, a newline, `(` or `)`.
    Sep,
    /// `|` or `|&`.
    Pipe,
    /// A redirection. Its target word is not kept.
    Redir,
}

/// Deeper `$(…)` nesting than this gives no tokens at all.
const MAX_DEPTH: usize = 64;

/// Splits a command into tokens. `None` when the nesting is too deep.
pub fn lex(cmd: &str) -> Option<Vec<Tok>> {
    Lexer {
        b: cmd.as_bytes(),
        i: 0,
        depth: 0,
    }
    .run(false)
}

struct Lexer<'a> {
    b: &'a [u8],
    i: usize,
    depth: usize,
}

struct Buf {
    text: Vec<u8>,
    plain: Option<usize>,
    start: usize,
}

impl Buf {
    /// Marks that the text from here on is quoted, escaped or expanded.
    fn mark(&mut self) {
        if self.plain.is_none() {
            self.plain = Some(self.text.len());
        }
    }
}

/// What the next word is for.
#[derive(Clone, Copy)]
enum Next {
    Arg,
    RedirTarget,
    HeredocEnd { tabs: bool },
}

struct State {
    toks: Vec<Tok>,
    word: Option<Buf>,
    next: Next,
    heredocs: Vec<(Vec<u8>, bool)>,
}

impl State {
    fn word(&mut self, start: usize) -> &mut Buf {
        self.word.get_or_insert_with(|| Buf {
            text: Vec::new(),
            plain: None,
            start,
        })
    }

    fn end_word(&mut self) {
        let Some(w) = self.word.take() else { return };
        match std::mem::replace(&mut self.next, Next::Arg) {
            Next::Arg => {
                let text = String::from_utf8(w.text)
                    .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
                let plain = w.plain.unwrap_or(text.len());
                self.toks.push(Tok::Word(Word {
                    text,
                    plain,
                    start: w.start,
                }));
            }
            Next::RedirTarget => {}
            Next::HeredocEnd { tabs } => self.heredocs.push((w.text, tabs)),
        }
    }

    fn op(&mut self, tok: Tok) {
        self.end_word();
        self.next = Next::Arg;
        self.toks.push(tok);
    }
}

impl Lexer<'_> {
    fn peek(&self, n: usize) -> Option<u8> {
        self.b.get(self.i + n).copied()
    }

    /// Moves on `n` bytes, but never past the end.
    fn adv(&mut self, n: usize) {
        self.i = (self.i + n).min(self.b.len());
    }

    /// Lexes to the end, or, when `nested`, to the `)` that closes a `$(`.
    fn run(&mut self, nested: bool) -> Option<Vec<Tok>> {
        let mut s = State {
            toks: Vec::new(),
            word: None,
            next: Next::Arg,
            heredocs: Vec::new(),
        };
        let mut parens = 0usize;
        while let Some(c) = self.peek(0) {
            let at = self.i;
            match c {
                b' ' | b'\t' | b'\r' => {
                    s.end_word();
                    self.i += 1;
                }
                b'\n' => {
                    s.op(Tok::Sep);
                    self.i += 1;
                    for (end, tabs) in std::mem::take(&mut s.heredocs) {
                        self.skip_heredoc(&end, tabs);
                    }
                }
                b'#' if s.word.is_none() => {
                    while self.peek(0).is_some_and(|c| c != b'\n') {
                        self.i += 1;
                    }
                }
                b'\\' => {
                    if self.peek(1) == Some(b'\n') {
                        self.adv(2);
                        continue;
                    }
                    let w = s.word(at);
                    w.mark();
                    if let Some(n) = self.peek(1) {
                        w.text.push(n);
                    }
                    self.adv(2);
                }
                b'\'' => {
                    let w = s.word(at);
                    w.mark();
                    self.i += 1;
                    self.single_quoted(w);
                }
                b'"' => {
                    let w = s.word(at);
                    w.mark();
                    self.i += 1;
                    self.double_quoted(w)?;
                }
                b'`' => {
                    s.word(at).mark();
                    self.i += 1;
                    self.backticks();
                    s.word(at).text.extend_from_slice(&self.b[at..self.i]);
                }
                b'$' => {
                    let w = s.word(at);
                    w.mark();
                    match self.peek(1) {
                        Some(b'\'') => {
                            self.adv(2);
                            self.ansi_c_quoted(w);
                        }
                        Some(b'"') => {
                            self.adv(2);
                            self.double_quoted(w)?;
                        }
                        Some(b'(' | b'{') => {
                            self.expansion()?;
                            w.text.extend_from_slice(&self.b[at..self.i]);
                        }
                        _ => {
                            w.text.push(b'$');
                            self.i += 1;
                        }
                    }
                }
                b';' => {
                    s.op(Tok::Sep);
                    self.i += 1;
                }
                b'&' => match self.peek(1) {
                    Some(b'>') => self.redirect(&mut s),
                    Some(b'&') => {
                        s.op(Tok::Sep);
                        self.adv(2);
                    }
                    _ => {
                        s.op(Tok::Sep);
                        self.i += 1;
                    }
                },
                b'|' => match self.peek(1) {
                    Some(b'|') => {
                        s.op(Tok::Sep);
                        self.adv(2);
                    }
                    Some(b'&') => {
                        s.op(Tok::Pipe);
                        self.adv(2);
                    }
                    _ => {
                        s.op(Tok::Pipe);
                        self.i += 1;
                    }
                },
                b'(' => {
                    parens += 1;
                    s.op(Tok::Sep);
                    self.i += 1;
                }
                b')' => {
                    self.i += 1;
                    if nested && parens == 0 {
                        s.end_word();
                        return Some(s.toks);
                    }
                    parens = parens.saturating_sub(1);
                    s.op(Tok::Sep);
                }
                b'<' | b'>' if self.peek(1) == Some(b'(') => {
                    // Process substitution: one word.
                    s.word(at).mark();
                    self.expansion()?;
                    s.word(at).text.extend_from_slice(&self.b[at..self.i]);
                }
                b'<' | b'>' => self.redirect(&mut s),
                _ => {
                    s.word(at).text.push(c);
                    self.i += 1;
                }
            }
        }
        s.end_word();
        Some(s.toks)
    }

    /// Skips `$(…)`, `${…}`, `<(…)` or `>(…)`, starting at its first byte.
    fn expansion(&mut self) -> Option<()> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return None;
        }
        let brace = self.peek(1) == Some(b'{');
        self.adv(2);
        if brace {
            self.braces()?;
        } else {
            self.run(true)?;
        }
        self.depth -= 1;
        Some(())
    }

    /// Skips the rest of a `${…}`.
    fn braces(&mut self) -> Option<()> {
        let mut depth = 0usize;
        let mut sink = Buf {
            text: Vec::new(),
            plain: None,
            start: 0,
        };
        while let Some(c) = self.peek(0) {
            match c {
                b'}' if depth == 0 => {
                    self.i += 1;
                    return Some(());
                }
                b'}' => {
                    depth -= 1;
                    self.i += 1;
                }
                b'{' => {
                    depth += 1;
                    self.i += 1;
                }
                b'\\' => self.adv(2),
                b'\'' => {
                    self.i += 1;
                    self.single_quoted(&mut sink);
                }
                b'"' => {
                    self.i += 1;
                    self.double_quoted(&mut sink)?;
                }
                b'`' => {
                    self.i += 1;
                    self.backticks();
                }
                b'$' if matches!(self.peek(1), Some(b'(' | b'{')) => self.expansion()?,
                _ => self.i += 1,
            }
            sink.text.clear();
        }
        Some(())
    }

    fn single_quoted(&mut self, w: &mut Buf) {
        while let Some(c) = self.peek(0) {
            self.i += 1;
            if c == b'\'' {
                return;
            }
            w.text.push(c);
        }
    }

    /// `$'…'`: a backslash escapes the next byte, which is kept as written.
    fn ansi_c_quoted(&mut self, w: &mut Buf) {
        while let Some(c) = self.peek(0) {
            match c {
                b'\'' => {
                    self.i += 1;
                    return;
                }
                b'\\' => {
                    w.text.push(c);
                    if let Some(n) = self.peek(1) {
                        w.text.push(n);
                    }
                    self.adv(2);
                }
                _ => {
                    w.text.push(c);
                    self.i += 1;
                }
            }
        }
    }

    fn double_quoted(&mut self, w: &mut Buf) -> Option<()> {
        while let Some(c) = self.peek(0) {
            let at = self.i;
            match c {
                b'"' => {
                    self.i += 1;
                    return Some(());
                }
                b'\\' => {
                    match self.peek(1) {
                        Some(n @ (b'"' | b'\\' | b'$' | b'`')) => w.text.push(n),
                        Some(b'\n') | None => {}
                        Some(n) => w.text.extend_from_slice(&[b'\\', n]),
                    }
                    self.adv(2);
                }
                b'$' if matches!(self.peek(1), Some(b'(' | b'{')) => {
                    self.expansion()?;
                    w.text.extend_from_slice(&self.b[at..self.i]);
                }
                b'`' => {
                    self.i += 1;
                    self.backticks();
                    w.text.extend_from_slice(&self.b[at..self.i]);
                }
                _ => {
                    w.text.push(c);
                    self.i += 1;
                }
            }
        }
        Some(())
    }

    /// Skips to after the closing backtick.
    fn backticks(&mut self) {
        while let Some(c) = self.peek(0) {
            match c {
                b'\\' => self.adv(2),
                b'`' => {
                    self.i += 1;
                    return;
                }
                _ => self.i += 1,
            }
        }
    }

    fn redirect(&mut self, s: &mut State) {
        // Digits right before the operator are the file descriptor (`2>`).
        match &s.word {
            Some(w) if w.plain.is_none() && w.text.iter().all(u8::is_ascii_digit) => s.word = None,
            _ => s.end_word(),
        }
        const OPS: [&[u8]; 12] = [
            b"<<<", b"<<-", b"&>>", b"<<", b"<>", b"<&", b">>", b">&", b">|", b"&>", b"<", b">",
        ];
        let rest = &self.b[self.i..];
        let op = OPS
            .iter()
            .find(|op| rest.starts_with(op))
            .unwrap_or(&OPS[11]);
        self.i += op.len();
        s.toks.push(Tok::Redir);
        s.next = match *op {
            b"<<" => Next::HeredocEnd { tabs: false },
            b"<<-" => Next::HeredocEnd { tabs: true },
            _ => Next::RedirTarget,
        };
    }

    /// Skips heredoc body lines, up to and including the end line.
    fn skip_heredoc(&mut self, end: &[u8], tabs: bool) {
        while self.i < self.b.len() {
            let stop = self.b[self.i..]
                .iter()
                .position(|&c| c == b'\n')
                .map_or(self.b.len(), |p| self.i + p);
            let mut line = &self.b[self.i..stop];
            if tabs {
                while let [b'\t', rest @ ..] = line {
                    line = rest;
                }
            }
            self.i = (stop + 1).min(self.b.len());
            if line == end {
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn words(cmd: &str) -> Vec<(String, bool, usize)> {
        lex(cmd)
            .unwrap()
            .into_iter()
            .filter_map(|t| match t {
                Tok::Word(w) => Some((w.text.clone(), w.is_plain(), w.start)),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn words_keep_their_offsets() {
        assert_eq!(
            words("  ab 'c d' e\"f\"g"),
            vec![
                ("ab".into(), true, 2),
                ("c d".into(), false, 5),
                ("efg".into(), false, 11),
            ]
        );
    }

    #[test]
    fn plain_counts_bytes_before_the_first_quote() {
        let t = lex("--msg=\"a b\"").unwrap();
        let Tok::Word(w) = &t[0] else { panic!() };
        assert_eq!((w.text.as_str(), w.plain), ("--msg=a b", 6));
    }

    #[test]
    fn redirections_drop_their_target() {
        assert_eq!(
            lex("a 2>&1 >f").unwrap(),
            vec![
                Tok::Word(Word {
                    text: "a".into(),
                    plain: 1,
                    start: 0
                }),
                Tok::Redir,
                Tok::Redir,
            ]
        );
    }

    #[test]
    fn deep_nesting_gives_none() {
        assert!(lex(&"$(".repeat(65)).is_none());
        assert!(lex(&"$(".repeat(60)).is_some());
        assert!(lex(&"${".repeat(65)).is_none());
        assert!(lex(&"<(".repeat(65)).is_none());
    }
}
