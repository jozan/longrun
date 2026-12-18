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

impl<'a> Lexer<'a> {
    fn peek(&self, n: usize) -> Option<u8> {
        self.b.get(self.i + n).copied()
    }

    /// Moves on `n` bytes, but never past the end.
    fn adv(&mut self, n: usize) {
        self.i = (self.i + n).min(self.b.len());
    }

    /// The bytes from `at` to here.
    fn since(&self, at: usize) -> &'a [u8] {
        let b = self.b;
        b.get(at..self.i).unwrap_or_default()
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
            match c {
                b' ' | b'\t' | b'\r' => {
                    s.end_word();
                    self.adv(1);
                }
                b'\n' => {
                    s.op(Tok::Sep);
                    self.adv(1);
                    for (end, tabs) in std::mem::take(&mut s.heredocs) {
                        self.skip_heredoc(&end, tabs);
                    }
                }
                b'#' if s.word.is_none() => {
                    while self.peek(0).is_some_and(|c| c != b'\n') {
                        self.adv(1);
                    }
                }
                b'(' => {
                    parens += 1;
                    s.op(Tok::Sep);
                    self.adv(1);
                }
                b')' => {
                    self.adv(1);
                    if nested && parens == 0 {
                        s.end_word();
                        return Some(s.toks);
                    }
                    parens = parens.saturating_sub(1);
                    s.op(Tok::Sep);
                }
                b';' | b'&' | b'|' => self.operator(&mut s, c),
                b'<' | b'>' if self.peek(1) != Some(b'(') => self.redirect(&mut s),
                _ => self.word_part(&mut s, c)?,
            }
        }
        s.end_word();
        Some(s.toks)
    }

    /// `;`, `&`, `&&`, `|`, `||` or `|&`. `&>` is a redirection.
    fn operator(&mut self, s: &mut State, c: u8) {
        let (tok, len) = match (c, self.peek(1)) {
            (b'&', Some(b'>')) => return self.redirect(s),
            (b'&', Some(b'&')) | (b'|', Some(b'|')) => (Tok::Sep, 2),
            (b'|', Some(b'&')) => (Tok::Pipe, 2),
            (b'|', _) => (Tok::Pipe, 1),
            _ => (Tok::Sep, 1),
        };
        s.op(tok);
        self.adv(len);
    }

    /// Adds the next piece of a word: a byte, a quoted part or an expansion.
    fn word_part(&mut self, s: &mut State, c: u8) -> Option<()> {
        if c == b'\\' && self.peek(1) == Some(b'\n') {
            self.adv(2); // a line continuation
            return Some(());
        }
        let at = self.i;
        let w = s.word(at);
        if !matches!(c, b'\\' | b'\'' | b'"' | b'$' | b'`' | b'<' | b'>') {
            w.text.push(c);
            self.adv(1);
            return Some(());
        }
        w.mark();
        match (c, self.peek(1)) {
            (b'\\', next) => {
                w.text.extend(next);
                self.adv(2);
            }
            (b'\'', _) => {
                self.adv(1);
                self.single_quoted(w);
            }
            (b'"', _) => {
                self.adv(1);
                self.double_quoted(w)?;
            }
            (b'$', Some(b'\'')) => {
                self.adv(2);
                self.ansi_c_quoted(w);
            }
            (b'$', Some(b'"')) => {
                self.adv(2);
                self.double_quoted(w)?;
            }
            (b'$', Some(b'(' | b'{')) | (b'<' | b'>', _) => {
                // `$(…)`, `${…}`, or a process substitution `<(…)`.
                self.expansion()?;
                w.text.extend_from_slice(self.since(at));
            }
            (b'$', _) => {
                w.text.push(c);
                self.adv(1);
            }
            _ => {
                self.adv(1);
                self.backticks();
                w.text.extend_from_slice(self.since(at));
            }
        }
        Some(())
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
                    self.adv(1);
                    return Some(());
                }
                b'}' => {
                    depth -= 1;
                    self.adv(1);
                }
                b'{' => {
                    depth += 1;
                    self.adv(1);
                }
                b'\\' => self.adv(2),
                b'\'' => {
                    self.adv(1);
                    self.single_quoted(&mut sink);
                }
                b'"' => {
                    self.adv(1);
                    self.double_quoted(&mut sink)?;
                }
                b'`' => {
                    self.adv(1);
                    self.backticks();
                }
                b'$' if matches!(self.peek(1), Some(b'(' | b'{')) => self.expansion()?,
                _ => self.adv(1),
            }
            sink.text.clear();
        }
        Some(())
    }

    fn single_quoted(&mut self, w: &mut Buf) {
        while let Some(c) = self.peek(0) {
            self.adv(1);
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
                    self.adv(1);
                    return;
                }
                b'\\' => {
                    w.text.push(c);
                    w.text.extend(self.peek(1));
                    self.adv(2);
                }
                _ => {
                    w.text.push(c);
                    self.adv(1);
                }
            }
        }
    }

    fn double_quoted(&mut self, w: &mut Buf) -> Option<()> {
        while let Some(c) = self.peek(0) {
            let at = self.i;
            match c {
                b'"' => {
                    self.adv(1);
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
                    w.text.extend_from_slice(self.since(at));
                }
                b'`' => {
                    self.adv(1);
                    self.backticks();
                    w.text.extend_from_slice(self.since(at));
                }
                _ => {
                    w.text.push(c);
                    self.adv(1);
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
                    self.adv(1);
                    return;
                }
                _ => self.adv(1),
            }
        }
    }

    fn redirect(&mut self, s: &mut State) {
        const OPS: [&[u8]; 12] = [
            b"<<<", b"<<-", b"&>>", b"<<", b"<>", b"<&", b">>", b">&", b">|", b"&>", b"<", b">",
        ];
        // Digits right before the operator are the file descriptor (`2>`).
        match &s.word {
            Some(w) if w.plain.is_none() && w.text.iter().all(u8::is_ascii_digit) => s.word = None,
            _ => s.end_word(),
        }
        let b = self.b;
        let rest = b.get(self.i..).unwrap_or_default();
        let op = OPS
            .into_iter()
            .find(|op| rest.starts_with(op))
            .unwrap_or(b">");
        self.adv(op.len());
        s.toks.push(Tok::Redir);
        s.next = match op {
            b"<<" => Next::HeredocEnd { tabs: false },
            b"<<-" => Next::HeredocEnd { tabs: true },
            _ => Next::RedirTarget,
        };
    }

    /// Skips heredoc body lines, up to and including the end line.
    fn skip_heredoc(&mut self, end: &[u8], tabs: bool) {
        let b = self.b;
        while let Some(rest) = b.get(self.i..).filter(|r| !r.is_empty()) {
            let len = rest.iter().position(|&c| c == b'\n').unwrap_or(rest.len());
            let mut line = rest.get(..len).unwrap_or_default();
            if tabs {
                while let [b'\t', more @ ..] = line {
                    line = more;
                }
            }
            self.adv(len + 1);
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

/// Single-quotes a string for sh, bash and zsh: `'` becomes `'\''`.
#[must_use]
pub fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod quote_tests {
    use super::*;
    use crate::testdir::nasty;
    use proptest::prelude::*;
    use std::process::Command;

    /// What `shell` prints for `printf '%s' <quoted>`.
    fn through(shell: &str, s: &str) -> String {
        let out = Command::new(shell)
            .arg("-c")
            .arg(format!("printf '%s' {}", quote(s)))
            .output()
            .unwrap();
        assert!(out.status.success(), "{shell} failed on {s:?}");
        String::from_utf8(out.stdout).unwrap()
    }

    #[test]
    fn simple() {
        assert_eq!(quote(""), "''");
        assert_eq!(quote("a b"), "'a b'");
        assert_eq!(quote("it's"), "'it'\\''s'");
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        #[test]
        fn survives_real_shells(s in nasty(40)) {
            for shell in ["/bin/sh", "/bin/zsh", "/bin/bash"] {
                prop_assert_eq!(through(shell, &s), s.clone(), "in {}", shell);
            }
        }

        #[test]
        fn survives_zsh_with_any_text(s in "[^\\x00]{0,200}") {
            prop_assert_eq!(through("/bin/zsh", &s), s);
        }
    }

    #[test]
    fn long_input_through_zsh() {
        let s = "a'b\"c$(d)`e`\n".repeat(5000);
        assert_eq!(through("/bin/zsh", &s), s);
    }
}
