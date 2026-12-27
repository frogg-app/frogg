//! Splits a shell command into its simple commands for `state::explain`. Reads quoting, variables,
//! substitutions, redirections and heredocs; expands nothing and runs nothing.

#[derive(Debug, Clone, PartialEq)]
pub enum Part {
    /// Text, and whether it was quoted.
    Lit(String, bool),
    /// `$name`, and whether it was in quotes.
    Var(String, bool),
    /// The command inside `$(…)`, backticks or `<(…)`.
    Sub(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Word(pub Vec<Part>);

impl Word {
    pub fn plain(t: &str) -> Self {
        Self(vec![Part::Lit(t.to_owned(), true)])
    }

    /// The word when it is bare text: what a keyword or a name has to be.
    pub fn literal(&self) -> Option<String> {
        match self.0.as_slice() {
            [Part::Lit(t, false)] => Some(t.clone()),
            _ => None,
        }
    }

    /// `name=value`.
    pub fn assignment(&self) -> Option<(String, Word)> {
        let Some(Part::Lit(t, false)) = self.0.first() else {
            return None;
        };
        let (name, rest) = t.split_once('=')?;
        let name = name.trim_end_matches('+');
        let ok = !name.is_empty()
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !ok {
            return None;
        }
        let mut parts = vec![Part::Lit(rest.to_owned(), false)];
        parts.extend(self.0[1..].iter().cloned());
        Some((name.to_owned(), Word(parts)))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Redir {
    pub op: String,
    pub target: Word,
}

/// One simple command, with the operator in front of it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Seg {
    pub before: String,
    pub words: Vec<Word>,
    pub redirs: Vec<Redir>,
    pub heredoc: Option<String>,
    /// Commands an unquoted heredoc substitutes in.
    pub heredoc_subs: Vec<String>,
}

impl Seg {
    pub fn starts(&self, w: &str) -> bool {
        self.words.first().and_then(Word::literal).as_deref() == Some(w)
    }

    pub fn has_word(&self, w: &str) -> bool {
        self.words.iter().any(|x| x.literal().as_deref() == Some(w))
    }
}

/// `w` as one shell word.
pub fn quote(w: &str) -> String {
    let plain = |c: char| c.is_alphanumeric() || "-_./:=@%+,~".contains(c);
    if !w.is_empty() && w.chars().all(plain) {
        w.to_owned()
    } else {
        format!("'{}'", w.replace('\'', "'\\''"))
    }
}

struct Lexer {
    c: Vec<char>,
    i: usize,
}

impl Lexer {
    fn peek(&self, n: usize) -> Option<char> {
        self.c.get(self.i + n).copied()
    }

    /// The text up to the `)` that closes what was just opened; past it afterwards.
    fn until_paren(&mut self) -> Option<String> {
        let start = self.i;
        let mut depth = 1;
        while let Some(c) = self.peek(0) {
            match c {
                '\\' => self.i += 1,
                '\'' => {
                    self.i += 1;
                    while self.peek(0)? != '\'' {
                        self.i += 1;
                    }
                }
                '"' => {
                    self.i += 1;
                    while self.peek(0)? != '"' {
                        match self.peek(0)? {
                            '\\' => self.i += 2,
                            '$' if self.peek(1) == Some('(') => {
                                self.i += 2;
                                self.until_paren()?;
                            }
                            _ => self.i += 1,
                        }
                    }
                }
                '(' => depth += 1,
                ')' => {
                    depth -= 1;
                    if depth == 0 {
                        let t = self.c[start..self.i].iter().collect();
                        self.i += 1;
                        return Some(t);
                    }
                }
                _ => {}
            }
            self.i += 1;
        }
        None
    }

    /// `$…` or a backtick at the cursor.
    fn dollar(&mut self, quoted: bool, out: &mut Vec<Part>) -> Option<()> {
        if self.peek(0) == Some('`') {
            self.i += 1;
            let mut t = String::new();
            loop {
                match self.peek(0)? {
                    '`' => break,
                    '\\' => {
                        self.i += 1;
                        t.push(self.peek(0)?);
                    }
                    c => t.push(c),
                }
                self.i += 1;
            }
            self.i += 1;
            out.push(Part::Sub(t));
            return Some(());
        }
        self.i += 1;
        match self.peek(0) {
            Some('(') if self.peek(1) == Some('(') => {
                self.i += 1;
                let t = self.until_paren()?;
                // Arithmetic can hold a substitution of its own.
                self.nested(&t, out);
                lit(out, &format!("$({t})"), quoted);
            }
            Some('(') => {
                self.i += 1;
                let t = self.until_paren()?;
                out.push(Part::Sub(t));
            }
            Some('{') => {
                let start = self.i + 1;
                let mut depth = 0;
                loop {
                    match self.peek(0)? {
                        '{' => depth += 1,
                        '}' => depth -= 1,
                        '\\' => self.i += 1,
                        _ => {}
                    }
                    self.i += 1;
                    if depth == 0 {
                        break;
                    }
                }
                let t: String = self.c[start..self.i - 1].iter().collect();
                if t.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                    out.push(Part::Var(t, quoted));
                } else {
                    self.nested(&t, out);
                    lit(out, &format!("${{{t}}}"), quoted);
                }
            }
            Some(c) if c.is_ascii_alphabetic() || c == '_' => {
                let start = self.i;
                while self
                    .peek(0)
                    .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
                {
                    self.i += 1;
                }
                out.push(Part::Var(self.c[start..self.i].iter().collect(), quoted));
            }
            // `$'…'`: the escapes stay as written.
            Some('\'') if !quoted => {
                self.i += 1;
                let start = self.i;
                while self.peek(0)? != '\'' {
                    self.i += if self.peek(0) == Some('\\') { 2 } else { 1 };
                }
                let t: String = self.c[start..self.i].iter().collect();
                self.i += 1;
                lit(out, &t, true);
            }
            _ => lit(out, "$", quoted),
        }
        Some(())
    }

    fn nested(&self, t: &str, out: &mut Vec<Part>) {
        for p in substitutions(t) {
            out.push(Part::Sub(p));
        }
    }

    fn double(&mut self, out: &mut Vec<Part>) -> Option<()> {
        lit(out, "", true);
        loop {
            match self.peek(0)? {
                '"' => {
                    self.i += 1;
                    return Some(());
                }
                '\\' => {
                    let n = self.peek(1)?;
                    match n {
                        '\n' => {}
                        '"' | '\\' | '$' | '`' => lit(out, &n.to_string(), true),
                        _ => lit(out, &format!("\\{n}"), true),
                    }
                    self.i += 2;
                }
                '$' | '`' => self.dollar(true, out)?,
                c => {
                    lit(out, &c.to_string(), true);
                    self.i += 1;
                }
            }
        }
    }
}

fn lit(out: &mut Vec<Part>, t: &str, quoted: bool) {
    if let Some(Part::Lit(p, q)) = out.last_mut() {
        if *q == quoted {
            p.push_str(t);
            return;
        }
    }
    out.push(Part::Lit(t.to_owned(), quoted));
}

/// The commands text in double quotes would substitute in.
fn substitutions(t: &str) -> Vec<String> {
    let mut lx = Lexer {
        c: t.chars().collect(),
        i: 0,
    };
    let mut parts = Vec::new();
    while let Some(c) = lx.peek(0) {
        match c {
            '\\' => lx.i += 2,
            '$' | '`' => {
                if lx.dollar(true, &mut parts).is_none() {
                    break;
                }
            }
            _ => lx.i += 1,
        }
    }
    parts
        .into_iter()
        .filter_map(|p| match p {
            Part::Sub(s) => Some(s),
            _ => None,
        })
        .collect()
}

struct Doc {
    seg: usize,
    end: String,
    quoted: bool,
    tabs: bool,
}

/// The simple commands of `text`, or `None` when it does not parse (an open quote, say).
pub fn parse(text: &str) -> Option<Vec<Seg>> {
    let mut lx = Lexer {
        c: text.chars().collect(),
        i: 0,
    };
    let mut segs = vec![Seg::default()];
    let mut word: Option<Vec<Part>> = None;
    let mut redir: Option<String> = None;
    let mut docs: Vec<Doc> = Vec::new();

    fn end(
        word: &mut Option<Vec<Part>>,
        redir: &mut Option<String>,
        segs: &mut [Seg],
        docs: &mut Vec<Doc>,
    ) {
        let Some(w) = word.take().map(Word) else {
            return;
        };
        let n = segs.len() - 1;
        let seg = &mut segs[n];
        match redir.take() {
            None => seg.words.push(w),
            Some(op) if op == "<<" || op == "<<-" => {
                let quoted = w.0.iter().any(|p| matches!(p, Part::Lit(_, true)));
                let end =
                    w.0.iter()
                        .map(|p| match p {
                            Part::Lit(t, _) | Part::Sub(t) => t.clone(),
                            Part::Var(v, _) => format!("${v}"),
                        })
                        .collect();
                docs.push(Doc {
                    seg: n,
                    end,
                    quoted,
                    tabs: op == "<<-",
                });
            }
            Some(op) if op == "<<<" => {
                let text = w.0.iter().map(|p| match p {
                    Part::Lit(t, _) => t.clone(),
                    Part::Var(v, _) => format!("${v}"),
                    Part::Sub(_) => String::new(),
                });
                seg.heredoc = Some(text.collect());
                seg.heredoc_subs.extend(w.0.iter().filter_map(|p| match p {
                    Part::Sub(s) => Some(s.clone()),
                    _ => None,
                }));
            }
            Some(op) => seg.redirs.push(Redir { op, target: w }),
        }
    }

    while let Some(c) = lx.peek(0) {
        let two: String = lx.c[lx.i..].iter().take(2).collect();
        match c {
            '\n' => {
                end(&mut word, &mut redir, &mut segs, &mut docs);
                lx.i += 1;
                for d in docs.drain(..) {
                    let mut body = String::new();
                    loop {
                        if lx.i >= lx.c.len() {
                            break;
                        }
                        let stop = lx.c[lx.i..]
                            .iter()
                            .position(|c| *c == '\n')
                            .map_or(lx.c.len(), |p| lx.i + p);
                        let line: String = lx.c[lx.i..stop].iter().collect();
                        lx.i = (stop + 1).min(lx.c.len());
                        let line = if d.tabs {
                            line.trim_start_matches('\t')
                        } else {
                            &line
                        };
                        if line == d.end {
                            break;
                        }
                        body.push_str(line);
                        body.push('\n');
                    }
                    let seg = &mut segs[d.seg];
                    if !d.quoted {
                        seg.heredoc_subs.extend(substitutions(&body));
                    }
                    seg.heredoc = Some(body);
                }
                segs.push(Seg {
                    before: ";".into(),
                    ..Seg::default()
                });
            }
            c if c.is_whitespace() => {
                end(&mut word, &mut redir, &mut segs, &mut docs);
                lx.i += 1;
            }
            '#' if word.is_none() => {
                while lx.peek(0).is_some_and(|c| c != '\n') {
                    lx.i += 1;
                }
            }
            '\\' => {
                match lx.peek(1) {
                    Some('\n') => {}
                    Some(n) => lit(word.get_or_insert_default(), &n.to_string(), true),
                    None => return None,
                }
                lx.i += 2;
            }
            '\'' => {
                lx.i += 1;
                let start = lx.i;
                while lx.peek(0)? != '\'' {
                    lx.i += 1;
                }
                let t: String = lx.c[start..lx.i].iter().collect();
                lx.i += 1;
                lit(word.get_or_insert_default(), &t, true);
            }
            '"' => {
                lx.i += 1;
                lx.double(word.get_or_insert_default())?;
            }
            '$' | '`' => lx.dollar(false, word.get_or_insert_default())?,
            '<' | '>' if two.ends_with('(') => {
                lx.i += 2;
                let t = lx.until_paren()?;
                word.get_or_insert_default().push(Part::Sub(t));
            }
            '&' | '<' | '>' if c != '&' || two == "&>" => {
                // `2>`: the number belongs to the redirection.
                let fd = word.as_ref().is_some_and(|w| {
                    matches!(w.as_slice(), [Part::Lit(t, false)] if t.chars().all(|c| c.is_ascii_digit()))
                });
                if fd {
                    word = None;
                }
                end(&mut word, &mut redir, &mut segs, &mut docs);
                const OPS: [&str; 11] = [
                    "&>>", "<<<", "<<-", "&>", "<<", ">>", ">&", ">|", "<&", "<>", ">",
                ];
                let ahead: String = lx.c[lx.i..].iter().take(3).collect();
                let op = OPS.iter().find(|o| ahead.starts_with(**o)).unwrap_or(&"<");
                lx.i += op.len();
                redir = Some((*op).to_owned());
            }
            '|' | '&' | ';' | '(' | ')' => {
                end(&mut word, &mut redir, &mut segs, &mut docs);
                let op = match two.as_str() {
                    "&&" | "||" | "|&" | ";;" => two,
                    _ => c.to_string(),
                };
                lx.i += op.len();
                segs.push(Seg {
                    before: op,
                    ..Seg::default()
                });
            }
            _ => {
                lit(word.get_or_insert_default(), &c.to_string(), false);
                lx.i += 1;
            }
        }
    }
    end(&mut word, &mut redir, &mut segs, &mut docs);
    redir.is_none().then_some(segs)
}
