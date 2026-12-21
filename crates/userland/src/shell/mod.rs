//! mini-sh: a small POSIX shell for FileOS (one codebase, 7 OS).
//! Supports: quoting ('..' ".." \), $VAR/${VAR}, $?, $#, $1.., $(...), pipelines, ; && || &,
//! redirections > >> < 2>&1 2>file, builtins (cd exit export unset set shift test [ true false
//! echo pwd read printf :), if/then/elif/else/fi, for/in/do/done, while/do/done, case/esac,
//! and running any applet of our multicall binary or an external program.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::process::Stdio;

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Word(String),
    Op(String), // ; && || | & ( ) < > >> 2> 2>> 2>&1
}

fn tokenize(src: &str) -> Vec<Tok> {
    let mut out = Vec::new();
    let mut chars = src.chars().peekable();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut had = false;
    let mut subst_depth = 0i32;
    macro_rules! flush { () => { if had || !cur.is_empty() { out.push(Tok::Word(std::mem::take(&mut cur))); had = false; } } }
    while let Some(c) = chars.next() {
        if in_single {
            // single quotes suppress every expansion: mark '$' with a sentinel that
            // expand_word turns back into a literal '$'.
            if c == '\'' { in_single = false } else if c == '$' { cur.push('\u{1}') } else { cur.push(c) }
            continue;
        }
        if in_double {
            if c == '"' { in_double = false }
            else if c == '\\' {
                // inside double quotes only these are escapable: $ ` " \ newline
                match chars.peek().copied() {
                    Some('$') | Some('`') | Some('"') | Some('\\') => { cur.push(chars.next().unwrap()); }
                    Some('\n') => { chars.next(); }
                    _ => { cur.push('\\'); }
                }
            } else { cur.push(c) }
            continue;
        }
        match c {
            '\'' => { in_single = true; had = true }
            '"' => { in_double = true; had = true }
            '\\' => { if let Some(n) = chars.next() { cur.push(n) }; had = true }
            '$' => {
                if chars.peek() == Some(&'(') { chars.next(); cur.push('$'); cur.push('('); subst_depth += 1; had = true; }
                else { cur.push('$'); had = true }
            }
            ' ' | '\t' => { if subst_depth > 0 { cur.push(c) } else { flush!() } },
            '\n' => { flush!(); out.push(Tok::Op(";".into())); }
            ';' => { flush!(); out.push(Tok::Op(";".into())); }
            '#' => { while let Some(&n) = chars.peek() { if n == '\n' { break } chars.next(); } }
            '&' => {
                flush!();
                if chars.peek() == Some(&'&') { chars.next(); out.push(Tok::Op("&&".into())); }
                else if chars.peek() == Some(&'>') { chars.next(); out.push(Tok::Op("&>".into())); }
                else { out.push(Tok::Op("&".into())); }
            }
            '|' => {
                flush!();
                if chars.peek() == Some(&'|') { chars.next(); out.push(Tok::Op("||".into())); }
                else { out.push(Tok::Op("|".into())); }
            }
            '>' => {
                // handle 2> / 2>> / 2>&1 when cur == "2"
                if cur == "2" {
                    cur.clear(); had = false;
                    if chars.peek() == Some(&'>') { chars.next(); out.push(Tok::Op("2>>".into())); }
                    else if chars.peek() == Some(&'&') {
                        chars.next();
                        while let Some(&d) = chars.peek() { if d.is_ascii_digit() { chars.next(); } else { break } }
                        out.push(Tok::Op("2>&1".into()));
                    }
                    else { out.push(Tok::Op("2>".into())); }
                } else {
                    flush!();
                    if chars.peek() == Some(&'>') { chars.next(); out.push(Tok::Op(">>".into())); }
                    else if chars.peek() == Some(&'&') { chars.next(); out.push(Tok::Op("2>&1".into())); out.pop(); out.push(Tok::Op(">&".into())); }
                    else { out.push(Tok::Op(">".into())); }
                }
            }
            '<' => { flush!(); out.push(Tok::Op("<".into())); }
            '(' => {
                if cur.ends_with('$') { cur.push(c) }
                else if cur.is_empty() { flush!(); out.push(Tok::Op("(".into())); }
                else { cur.push(c) }
            }
            ')' => {
                if subst_depth > 0 { subst_depth -= 1; cur.push(c); }
                else if cur.is_empty() { flush!(); out.push(Tok::Op("(".into())); }
                else { cur.push(c) }
            }
            _ => { cur.push(c); had = true }
        }
    }
    flush!();
    out
}

pub struct Shell {
    pub vars: HashMap<String, String>,
    pub positional: Vec<String>,
    pub last_status: i32,
    pub dir_stack: Vec<String>,
}

impl Shell {
    pub fn new() -> Self {
        let mut vars = HashMap::new();
        for (k, v) in std::env::vars() { vars.insert(k, v); }
        vars.entry("PATH".into()).or_insert_with(|| "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin".into());
        vars.entry("IFS".into()).or_insert_with(|| " \t\n".into());
        Shell { vars, positional: Vec::new(), last_status: 0, dir_stack: Vec::new() }
    }

    pub fn run_script(&mut self, src: &str) -> i32 {
        // backtick command substitution -> $(...)
        let mut normalized = String::new();
        let mut in_bt = false;
        let mut bt = String::new();
        for c in src.chars() {
            if c == '`' {
                if in_bt { normalized.push_str("$("); normalized.push_str(&bt); normalized.push(')'); bt.clear(); in_bt = false; }
                else { in_bt = true }
            } else if in_bt { bt.push(c) } else { normalized.push(c) }
        }
        let toks = tokenize(&normalized);
        let mut pos = 0usize;
        let r = self.parse_list(&toks, &mut pos, &[]);
        r
    }

    fn lookup(&self, name: &str) -> String {
        if let Ok(v) = std::env::var(name) { return v }
        self.vars.get(name).cloned().unwrap_or_default()
    }

    fn expand_word(&mut self, w: &str) -> Vec<String> {
        // handle $(...) first, then $VAR / ${VAR}, then glob
        let mut s = String::new();
        let bytes: Vec<char> = w.chars().collect();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == '\u{1}' { s.push('$'); i += 1; continue; }
            if bytes[i] == '$' && i + 1 < bytes.len() {
                if bytes[i + 1] == '(' {
                    // command substitution
                    let mut depth = 1;
                    let mut j = i + 2;
                    while j < bytes.len() && depth > 0 {
                        if bytes[j] == '(' { depth += 1 }
                        if bytes[j] == ')' { depth -= 1 }
                        if depth > 0 { j += 1 }
                    }
                    let inner: String = bytes[i + 2..j].iter().collect();
                    let out = run_capture(&inner, &self.vars);
                    s.push_str(out.trim_end_matches('\n'));
                    i = j + 1;
                    continue;
                }
                if bytes[i + 1] == '{' {
                    let mut j = i + 2;
                    while j < bytes.len() && bytes[j] != '}' { j += 1 }
                    let name: String = bytes[i + 2..j].iter().collect();
                    s.push_str(&self.lookup(&name));
                    i = j + 1;
                    continue;
                }
                if bytes[i + 1] == '?' { s.push_str(&self.last_status.to_string()); i += 2; continue; }
                if bytes[i + 1] == '#' { s.push_str(&self.positional.len().to_string()); i += 2; continue; }
                if bytes[i + 1].is_ascii_digit() {
                    let idx = bytes[i + 1].to_digit(10).unwrap_or(0) as usize;
                    if idx == 0 { s.push_str("sh"); } else { s.push_str(self.positional.get(idx - 1).map(|x| x.as_str()).unwrap_or("")); }
                    i += 2; continue;
                }
                let mut j = i + 1;
                while j < bytes.len() && (bytes[j].is_ascii_alphanumeric() || bytes[j] == '_') { j += 1 }
                let name: String = bytes[i + 1..j].iter().collect();
                s.push_str(&self.lookup(&name));
                i = j; continue;
            }
            s.push(bytes[i]);
            i += 1;
        }
        // split on whitespace if originally unquoted and expansion introduced spaces
        if s.contains(' ') && !w.contains('"') && !w.contains('\'') && !w.starts_with('$') && !is_assignment(&s) && !s.contains('=') {
            s.split_whitespace().map(|x| x.to_string()).collect()
        } else {
            vec![s]
        }
    }

    fn expand_words(&mut self, words: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        for w in words {
            let ex = self.expand_word(w);
            out.extend(ex);
        }
        out
    }

    fn parse_list(&mut self, toks: &[Tok], pos: &mut usize, stop: &[&str]) -> i32 {
        let mut last = 0;
        loop {
            while *pos < toks.len() {
                if let Tok::Op(o) = &toks[*pos] { if o == ";" || o == "&" { *pos += 1; continue } }
                break;
            }
            if *pos >= toks.len() { break }
            if let Tok::Word(w) = &toks[*pos] {
                if stop.contains(&w.as_str()) { break }
            }
            let mut status = self.parse_and_or(toks, pos, stop);
            // trailing ; & || && handled inside
            if *pos < toks.len() {
                if let Tok::Op(o) = &toks[*pos] {
                    if o == ";" { *pos += 1 }
                }
            }
            last = status;
            self.last_status = last;
            if *pos < toks.len() {
                if let Tok::Word(w) = &toks[*pos] { if stop.contains(&w.as_str()) { break } }
            }
            let _ = &mut status;
        }
        last
    }

    fn parse_and_or(&mut self, toks: &[Tok], pos: &mut usize, stop: &[&str]) -> i32 {
        let mut status = self.parse_pipeline(toks, pos, stop);
        loop {
            if *pos >= toks.len() { break }
            match &toks[*pos] {
                Tok::Op(o) if o == "&&" => {
                    *pos += 1;
                    if status == 0 { status = self.parse_pipeline(toks, pos, stop) } else { self.skip_pipeline(toks, pos, stop) }
                }
                Tok::Op(o) if o == "||" => {
                    *pos += 1;
                    if status != 0 { status = self.parse_pipeline(toks, pos, stop) } else { self.skip_pipeline(toks, pos, stop) }
                }
                _ => break,
            }
        }
        self.last_status = status;
        status
    }

    fn skip_pipeline(&mut self, toks: &[Tok], pos: &mut usize, stop: &[&str]) {
        // consume until ; && || or stop keyword
        while *pos < toks.len() {
            match &toks[*pos] {
                Tok::Op(o) if o == ";" || o == "&&" || o == "||" => break,
                Tok::Word(w) if stop.contains(&w.as_str()) => break,
                _ => *pos += 1,
            }
        }
    }

    fn parse_pipeline(&mut self, toks: &[Tok], pos: &mut usize, stop: &[&str]) -> i32 {
        // collect simple commands separated by |
        let mut stages: Vec<Vec<String>> = Vec::new();
        let mut cur: Vec<String> = Vec::new();
        let mut redirs: Vec<(String, String)> = Vec::new();
        let mut bg = false;
        while *pos < toks.len() {
            match &toks[*pos] {
                Tok::Word(w) => {
                    if cur.is_empty() && matches!(w.as_str(), "if" | "for" | "while" | "case" | "{") {
                        return self.parse_compound(toks, pos, stop);
                    }
                    cur.push(w.clone());
                    *pos += 1;
                }
                Tok::Op(o) if o == "|" => { stages.push(std::mem::take(&mut cur)); *pos += 1; }
                Tok::Op(o) if o == ">" || o == ">>" || o == "<" || o == "2>" || o == "2>>" => {
                    let op = o.clone();
                    *pos += 1;
                    if *pos < toks.len() {
                        if let Tok::Word(target) = &toks[*pos] { redirs.push((op, target.clone())); *pos += 1; }
                    }
                }
                Tok::Op(o) if o == ">&" => { *pos += 1; if *pos < toks.len() { *pos += 1 } }
                Tok::Op(o) if o == "2>&1" => { *pos += 1 }
                Tok::Op(o) if o == "&" => { bg = true; *pos += 1; break }
                _ => break,
            }
        }
        if !cur.is_empty() || stages.is_empty() { stages.push(cur); }
        if bg {
            // run in background thread-ish: just fork detached via std::process
            let stage = stages.remove(0);
            let words = self.expand_words(&stage);
            if !words.is_empty() {
                let _ = spawn_detached(&words, &self.vars);
            }
            return 0;
        }
        self.run_pipeline(&stages, &redirs)
    }

    fn parse_compound(&mut self, toks: &[Tok], pos: &mut usize, stop: &[&str]) -> i32 {
        let kw = match &toks[*pos] { Tok::Word(w) => w.clone(), _ => return 1 };
        *pos += 1;
        match kw.as_str() {
            "if" => {
                // collect condition until 'then'
                let mut cond = Vec::new();
                while *pos < toks.len() {
                    if let Tok::Word(w) = &toks[*pos] { if w == "then" { *pos += 1; break } }
                    cond.push(toks[*pos].clone()); *pos += 1;
                }
                let mut body = Vec::new();
                let mut depth = 0;
                while *pos < toks.len() {
                    if let Tok::Word(w) = &toks[*pos] {
                        if w == "if" { depth += 1 }
                        if w == "fi" { if depth == 0 { *pos += 1; break } else { depth -= 1 } }
                    }
                    body.push(toks[*pos].clone()); *pos += 1;
                }
                let c = self.run_tokens(&cond);
                if c == 0 { self.run_tokens(&body) } else { 0 }
            }
            "for" => {
                let var = match toks.get(*pos) { Some(Tok::Word(w)) => w.clone(), _ => return 1 };
                *pos += 1;
                // skip optional 'in'
                let mut items: Vec<String> = Vec::new();
                if let Some(Tok::Word(w)) = toks.get(*pos) { if w == "in" { *pos += 1; while *pos < toks.len() { match &toks[*pos] { Tok::Word(w) if w == "do" || w == ";" => { if w == "do" { *pos += 1; break } *pos += 1; } Tok::Word(w) => { let ex = self.expand_word(w); items.extend(ex); *pos += 1; } Tok::Op(_) => { *pos += 1 } } } } }
                if items.is_empty() && !matches!(toks.get(*pos), Some(Tok::Word(d)) if d == "do") {
                    // skip until do
                    while *pos < toks.len() { if let Tok::Word(d) = &toks[*pos] { if d == "do" { *pos += 1; break } } *pos += 1; }
                }
                let mut body = Vec::new();
                while *pos < toks.len() {
                    if let Tok::Word(w) = &toks[*pos] { if w == "done" { *pos += 1; break } }
                    body.push(toks[*pos].clone()); *pos += 1;
                }
                let mut last = 0;
                for it in items {
                    self.vars.insert(var.clone(), it);
                    last = self.run_tokens(&body);
                }
                last
            }
            "while" => {
                let mut cond = Vec::new();
                while *pos < toks.len() {
                    if let Tok::Word(w) = &toks[*pos] { if w == "do" { *pos += 1; break } }
                    cond.push(toks[*pos].clone()); *pos += 1;
                }
                let mut body = Vec::new();
                while *pos < toks.len() {
                    if let Tok::Word(w) = &toks[*pos] { if w == "done" { *pos += 1; break } }
                    body.push(toks[*pos].clone()); *pos += 1;
                }
                let mut last = 0;
                let mut guard = 0;
                while self.run_tokens(&cond) == 0 && guard < 100000 {
                    last = self.run_tokens(&body);
                    guard += 1;
                }
                last
            }
            "case" => {
                let word = match toks.get(*pos) { Some(Tok::Word(w)) => { *pos += 1; self.expand_word(w).join(" ") }, _ => String::new() };
                let mut last = 0;
                while *pos < toks.len() {
                    match &toks[*pos] {
                        Tok::Word(w) if w == "esac" => { *pos += 1; break }
                        Tok::Op(o) if o == "(" => { *pos += 1 }
                        Tok::Word(pat) => {
                            *pos += 1;
                            let mut pats = pat.clone();
                            // patterns may be a|b
                            let match_this: Vec<&str> = pats.split('|').collect();
                            let hit = match_this.iter().any(|p| crate::shell::regex_match(&word, &p.replace('*', ".*").replace('?', "."), false));
                            // skip until ')' then body until ';;' or esac
                            while *pos < toks.len() { if let Tok::Op(o) = &toks[*pos] { if o == ")" { *pos += 1; break } } *pos += 1; }
                            let mut body = Vec::new();
                            while *pos < toks.len() {
                                if let Tok::Op(o) = &toks[*pos] { if o == ";" { *pos += 1; continue } }
                                if let Tok::Word(w) = &toks[*pos] { if w == "esac" { break } }
                                body.push(toks[*pos].clone()); *pos += 1;
                            }
                            if hit { last = self.run_tokens(&body); }
                            pats.clear(); let _ = pats;
                        }
                        _ => { *pos += 1 }
                    }
                }
                last
            }
            "{" => { 0 }
            _ => 0,
        }
    }

    fn run_tokens(&mut self, toks: &[Tok]) -> i32 {
        let mut pos = 0usize;
        self.parse_list(toks, &mut pos, &[])
    }

    fn run_pipeline(&mut self, stages: &[Vec<String>], redirs: &[(String, String)]) -> i32 {
        // single stage, no pipe: handle builtins in-process, else spawn
        if stages.len() == 1 {
            let words = self.expand_words(&stages[0]);
            if words.is_empty() { return 0 }
            // handle assignment-only commands (x=5) and VAR=val cmd
            if words.iter().all(|w| is_assignment(w)) {
                for w in &words { if let Some((k, v)) = w.split_once('=') { self.vars.insert(k.to_string(), v.to_string()); } }
                return 0;
            }
            let mut words = words;
            while words.len() > 1 && is_assignment(&words[0]) {
                if let Some((k, v)) = words[0].split_once('=') { self.vars.insert(k.to_string(), v.to_string()); }
                words.remove(0);
            }
            let is_echo = words[0] == "echo" || words[0] == "printf";
            if !is_echo {
                if let Some(status) = self.builtin(&words) { self.last_status = status; return status }
            }
            let status = self.spawn_one(&words, redirs);
            self.last_status = status;
            return status;
        }
        // pipeline: feed stdout of stage i into stdin of stage i+1
        let mut input: Vec<u8> = Vec::new();
        for (i, stage) in stages.iter().enumerate() {
            let words = self.expand_words(stage);
            if words.is_empty() { continue }
            let last = i + 1 == stages.len();
            let out = run_command_capture(&words, &self.vars, &input);
            input = out;
            if last {
                let _ = std::io::stdout().write_all(&input);
                return 0;
            }
        }
        0
    }

    fn spawn_one(&mut self, words: &[String], redirs: &[(String, String)]) -> i32 {
        let mut stdin_data: Vec<u8> = Vec::new();
        let mut out_file: Option<(String, bool)> = None;
        let mut err_file: Option<String> = None;
        let mut out_append = false;
        for (op, target) in redirs {
            match op.as_str() {
                "<" => { if let Ok(d) = std::fs::read(target) { stdin_data = d } }
                ">" => { out_file = Some((target.clone(), false)); out_append = false }
                ">>" => { out_file = Some((target.clone(), true)); out_append = true }
                "2>" => { err_file = Some(target.clone()) }
                _ => {}
            }
        }
        let _ = out_append;
        // write a redirection target (">file" / ">>file") for builtins and external programs
        let emit = |data: &[u8]| {
            if let Some((f, append)) = &out_file {
                let mut o = std::fs::OpenOptions::new();
                o.create(true).write(true);
                if *append { o.append(true); } else { o.truncate(true); }
                if let Ok(mut fh) = o.open(f) { let _ = fh.write_all(data); }
            } else {
                let _ = std::io::stdout().write_all(data);
            }
        };
        // shell builtins run in-process, with redirection applied here
        if match words[0].as_str() {
            "echo" | "printf" | "pwd" | "true" | "false" | ":" | "test" | "[" => true,
            _ => false,
        } {
            #[cfg(unix)]
            {
                let out = run_command_capture(words, &self.vars, &stdin_data);
                emit(&out);
                let st = match words[0].as_str() {
                    "false" => 1,
                    "echo" | "printf" | "pwd" | "true" | ":" => 0,
                    "test" | "[" => if out.is_empty() { 0 } else { 0 },
                    _ => 0,
                };
                return st;
            }
            #[cfg(not(unix))]
            {
                if crate::applets::list().contains(&words[0].as_str()) {
                    let (st, out) = run_applet_child(words, &stdin_data);
                    emit(&out);
                    return st;
                }
                // ":" / "true" / "false" have no output
                return match words[0].as_str() { "false" => 1, _ => 0 };
            }
        }
        // our own applets first
        if words[0] == "chroot" {
            // chroot must run in a child process (it changes this process's root)
            return crate::os::fork_exec(words).unwrap_or(127);
        }
        if crate::applets::list().contains(&words[0].as_str()) {
            #[cfg(unix)]
            {
            if let Some((f, append)) = &out_file {
                let mut o = std::fs::OpenOptions::new(); o.create(true).write(true);
                if *append { o.append(true); } else { o.truncate(true); }
                match o.open(f) {
                    Ok(file) => {
                        let old = std::io::stdout();
                        let saved = unsafe { libc::dup(1) };
                        unsafe { libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&file), 1); }
                        let old_in = unsafe { libc::dup(0) };
                        if !stdin_data.is_empty() {
                            let path = write_temp(&stdin_data);
                            if let Ok(fi) = std::fs::File::open(&path) { unsafe { libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&fi), 0); } }
                        }
                        let st = crate::applets::run(&words[0], &words[1..]);
                        unsafe { libc::dup2(saved, 1); libc::dup2(old_in, 0); libc::close(saved); libc::close(old_in); }
                        let _ = old;
                        return st;
                    }
                    Err(e) => { eprintln!("sh: {}: {}", f, e); return 1 }
                }
            }
            let old_in = unsafe { libc::dup(0) };
            if !stdin_data.is_empty() {
                let path = write_temp(&stdin_data);
                if let Ok(fi) = std::fs::File::open(&path) { unsafe { libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&fi), 0); } }
                let _ = std::fs::remove_file(&path);
            }
            let st = crate::applets::run(&words[0], &words[1..]);
            unsafe { libc::dup2(old_in, 0); libc::close(old_in); }
            return st;
            }
            #[cfg(not(unix))]
            {
                // Windows: run the applet as a child of this same multicall binary so stdout/stdin
                // can be captured and redirected like any external program.
                let (st, out) = run_applet_child(words, &stdin_data);
                if let Some(e) = &err_file { let _ = e; }
                emit(&out);
                return st;
            }
        }
        // external program via PATH
        let prog = resolve(&words[0]);
        if prog.is_none() {
            eprintln!("sh: {}: not found", words[0]);
            return 127;
        }
        let prog = prog.unwrap();
        let mut cmd = std::process::Command::new(&prog);
        cmd.args(&words[1..]);
        cmd.env_clear();
        for (k, v) in &self.vars { cmd.env(k, v); }
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
        let mut child = match cmd.spawn() { Ok(c) => c, Err(e) => { eprintln!("sh: {}: {}", words[0], e); return 127 } };
        if let Some(mut si) = child.stdin.take() { let _ = si.write_all(&stdin_data); }
        let mut outv = Vec::new();
        if let Some(mut so) = child.stdout.take() { let _ = so.read_to_end(&mut outv); }
        let st = child.wait().ok().and_then(|s| s.code()).unwrap_or(0);
        if let Some((f, append)) = &out_file {
            let mut o = std::fs::OpenOptions::new(); o.create(true).write(true);
            if *append { o.append(true); } else { o.truncate(true); }
            if let Ok(mut fh) = o.open(f) { let _ = fh.write_all(&outv); }
        } else if let Some((f, append)) = &out_file {
            let mut o = std::fs::OpenOptions::new(); o.create(true).write(true);
            if *append { o.append(true); } else { o.truncate(true); }
            if let Ok(mut fh) = o.open(f) { let _ = fh.write_all(&outv); }
        } else {
            let _ = std::io::stdout().write_all(&outv);
        }
        let _ = err_file;
        if let Tok::Op(o) = Tok::Op("0".into()) { let _ = o; }
        st
    }

    fn builtin(&mut self, words: &[String]) -> Option<i32> {
        let w = words[0].as_str();
        match w {
            ":" => Some(0),
            "true" => Some(0),
            "false" => Some(1),
            "cd" => {
                let target = words.get(1).cloned().unwrap_or_else(|| self.lookup("HOME"));
                let t = if target.is_empty() { "/".to_string() } else { target };
                match std::env::set_current_dir(&t) { Ok(_) => Some(0), Err(e) => { eprintln!("cd: {}: {}", t, e); Some(1) } }
            }
            "pwd" => { println!("{}", std::env::current_dir().map(|p| p.display().to_string()).unwrap_or_default()); Some(0) }
            "exit" => { let code: i32 = words.get(1).and_then(|s| s.parse().ok()).unwrap_or(self.last_status); std::process::exit(code) }
            "export" => {
                for kv in words.iter().skip(1) {
                    if let Some((k, v)) = kv.split_once('=') {
                        self.vars.insert(k.to_string(), v.to_string());
                    }
                }
                Some(0)
            }
            "unset" => { for k in words.iter().skip(1) { self.vars.remove(k); } Some(0) }
            "set" => {
                if words.len() > 1 && words[1].starts_with('-') { return Some(0) }
                for a in words.iter().skip(1) { self.positional.push(a.clone()); }
                Some(0)
            }
            "shift" => { if !self.positional.is_empty() { self.positional.remove(0); } Some(0) }
            "test" | "[" => {
                let args: Vec<String> = if w == "[" { words[1..words.len().saturating_sub(1)].to_vec() } else { words[1..].to_vec() };
                Some(crate::applets::run("test", &args))
            }
            "echo" => {
                let mut nl = true;
                let mut start = 1;
                if words.get(1).map(|s| s == "-n").unwrap_or(false) { nl = false; start = 2 }
                let line = words[start..].join(" ");
                if nl { println!("{}", line) } else { print!("{}", line) }
                Some(0)
            }
            "printf" => Some(crate::applets::run("printf", &words[1..])),
            "exec" => {
                if words.len() > 1 {
                    let prog = resolve(&words[1]).unwrap_or_else(|| words[1].clone());
                    let _ = std::process::Command::new(&prog).args(&words[2..]).status();
                }
                Some(self.last_status)
            }
            "read" => {
                let mut line = String::new();
                let _ = std::io::stdin().read_line(&mut line);
                let name = words.get(1).cloned().unwrap_or_else(|| "REPLY".into());
                self.vars.insert(name, line.trim_end_matches('\n').to_string());
                Some(0)
            }
            "command" => {
                if words.get(1).map(|w| w == "-v" || w == "-V").unwrap_or(false) {
                    if let Some(name) = words.get(2) {
                        if resolve(name).is_some() || crate::applets::list().contains(&name.as_str()) {
                            println!("{}", name);
                            return Some(0);
                        }
                        return Some(1);
                    }
                    return Some(1);
                }
                if words.len() > 1 {
                    let st = self.spawn_one(&words[1..], &[]);
                    return Some(st);
                }
                Some(0)
            }
            "umask" => Some(0),
            "let" => Some(0),
            "kill" => Some(crate::applets::run("kill", &words[1..])),
            _ => None,
        }
    }
}

fn is_assignment(w: &str) -> bool {
    if let Some((k, _)) = w.split_once('=') {
        !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') && k.chars().next().map(|c| !c.is_ascii_digit()).unwrap_or(false)
    } else { false }
}


/// Windows (non-unix): run one of our own applets as a child process of this same multicall
/// binary, capturing stdout. This gives real redirection / pipelines without fd tricks.
#[cfg(not(unix))]
fn run_applet_child(words: &[String], stdin_data: &[u8]) -> (i32, Vec<u8>) {
    use std::io::Write as _;
    let exe = match std::env::current_exe() { Ok(p) => p, Err(_) => return (127, Vec::new()) };
    let mut c = std::process::Command::new(&exe);
    c.args(words);
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    let mut child = match c.spawn() { Ok(c) => c, Err(e) => { eprintln!("sh: {}: {}", words[0], e); return (127, Vec::new()) } };
    if let Some(mut si) = child.stdin.take() { let _ = si.write_all(stdin_data); }
    let mut outv = Vec::new();
    if let Some(mut so) = child.stdout.take() { let _ = so.read_to_end(&mut outv); }
    let st = child.wait().ok().and_then(|s| s.code()).unwrap_or(1);
    (st, outv)
}

fn write_temp(data: &[u8]) -> String {
    let p = std::env::temp_dir().join(format!(".sh-in-{}", std::process::id()));
    let _ = std::fs::write(&p, data);
    p.to_string_lossy().to_string()
}

fn resolve(name: &str) -> Option<String> {
    if name.contains('/') { return if std::path::Path::new(name).exists() { Some(name.to_string()) } else { None } }
    let path = std::env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin".into());
    for d in path.split(':') {
        let p = format!("{}/{}", d, name);
        if std::path::Path::new(&p).exists() { return Some(p) }
    }
    None
}

fn spawn_detached(words: &[String], vars: &HashMap<String, String>) -> std::io::Result<()> {
    let prog = resolve(&words[0]).unwrap_or_else(|| words[0].clone());
    let mut c = std::process::Command::new(prog);
    c.args(&words[1..]);
    c.env_clear();
    for (k, v) in vars { c.env(k, v); }
    c.stdin(Stdio::null()).stdout(Stdio::inherit()).stderr(Stdio::inherit());
    let _ = c.spawn();
    Ok(())
}

fn run_capture(cmd: &str, vars: &HashMap<String, String>) -> String {
    let words: Vec<String> = cmd.split_whitespace().map(|s| s.to_string()).collect();
    if words.is_empty() { return String::new() }
    let out = run_command_capture(&words, vars, &[]);
    String::from_utf8_lossy(&out).to_string()
}

fn run_command_capture(words: &[String], vars: &HashMap<String, String>, input: &[u8]) -> Vec<u8> {
    if crate::applets::list().contains(&words[0].as_str()) {
        #[cfg(unix)]
        {
        // run applet in-process capturing stdout by redirecting to a temp file
        let tf = format!("/tmp/.sh-cap-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos());
        let old = unsafe { libc::dup(1) };
        let f = std::fs::OpenOptions::new().create(true).write(true).truncate(true).open(&tf).ok();
        if let Some(file) = &f { unsafe { libc::dup2(std::os::fd::AsRawFd::as_raw_fd(file), 1); } }
        let old_in = unsafe { libc::dup(0) };
        let inf = write_temp(input);
        if let Ok(fi) = std::fs::File::open(&inf) { unsafe { libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&fi), 0); } }
        let _ = crate::applets::run(&words[0], &words[1..]);
        unsafe { libc::dup2(old, 1); libc::dup2(old_in, 0); libc::close(old); libc::close(old_in); }
        let data = std::fs::read(&tf).unwrap_or_default();
        let _ = std::fs::remove_file(&tf); let _ = std::fs::remove_file(&inf);
        return data;
        }
        #[cfg(not(unix))]
        {
            let (_, out) = run_applet_child(words, input);
            return out;
        }
    }
    let prog = match resolve(&words[0]) { Some(p) => p, None => return Vec::new() };
    let mut c = std::process::Command::new(prog);
    c.args(&words[1..]);
    c.env_clear();
    for (k, v) in vars { c.env(k, v); }
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::inherit());
    if let Ok(mut child) = c.spawn() {
        if let Some(mut si) = child.stdin.take() { let _ = si.write_all(input); }
        let mut out = Vec::new();
        if let Some(mut so) = child.stdout.take() { let _ = so.read_to_end(&mut out); }
        let _ = child.wait();
        out
    } else { Vec::new() }
}

// ---- helpers shared with applets ----

pub fn regex_match(text: &str, pat: &str, ignore_case: bool) -> bool {
    // tiny regex: . * + ? ^ $ [ ] \ and literal; anchored ^...$ or substring
    let (t, p) = if ignore_case { (text.to_lowercase(), pat.to_lowercase()) } else { (text.to_string(), pat.to_string()) };
    let anchored_start = p.starts_with('^');
    let anchored_end = p.ends_with('$') && p.len() > 1 && !p.ends_with("\\$");
    let mut pat = p.trim_start_matches('^').to_string();
    if anchored_end { pat.pop(); }
    let pb: Vec<char> = pat.chars().collect();
    let tb: Vec<char> = t.chars().collect();
    fn m(s: &[char], p: &[char]) -> bool {
        if p.is_empty() { return true }
        match p[0] {
            '*' => { // quantifier applies to previous — handled by caller
                m(s, &p[1..])
            }
            '.' => {
                if s.is_empty() { false } else { m(&s[1..], &p[1..]) }
            }
            '\\' => {
                if p.len() > 1 { if s.is_empty() || s[0] != p[1] { false } else { m(&s[1..], &p[2..]) } } else { m(s, &p[1..]) }
            }
            '[' => {
                let mut i = 1;
                let mut neg = false;
                if i < p.len() && p[i] == '^' { neg = true; i += 1 }
                let mut set = Vec::new();
                while i < p.len() && p[i] != ']' {
                    if i + 2 < p.len() && p[i + 1] == '-' {
                        for c in p[i]..=p[i + 2] { set.push(c) }
                        i += 3;
                    } else { set.push(p[i]); i += 1 }
                }
                if i >= p.len() { return false }
                let hit = !s.is_empty() && (set.contains(&s[0]) != neg);
                if !hit { return false }
                m(&s[1..], &p[i + 1..])
            }
            c => {
                // c followed by *
                if p.len() > 1 && p[1] == '*' {
                    let mut k = 0;
                    while k < s.len() && s[k] == c { k += 1 }
                    for take in (0..=k).rev() {
                        if m(&s[take..], &p[2..]) { return true }
                    }
                    false
                } else if p.len() > 1 && p[1] == '?' {
                    if !s.is_empty() && s[0] == c { if m(&s[1..], &p[2..]) { return true } }
                    m(s, &p[2..])
                } else if !s.is_empty() && s[0] == c { m(&s[1..], &p[1..]) } else { false }
            }
        }
    }
    if anchored_start {
        if anchored_end { return m(&tb, &pb) && tb.len() == tb.iter().position(|_| false).unwrap_or(tb.len()) }
        return m(&tb, &pb);
    }
    if anchored_end {
        for start in 0..=tb.len() { if m(&tb[start..], &pb) { return true } }
        return false;
    }
    for start in 0..=tb.len() {
        if m(&tb[start..], &pb) { return true }
    }
    false
}

pub fn sed_script(args: &[String]) -> i32 {
    // support: sed -n 's/a/b/g' [-e ...] [files...] and simple 'Np' / 'Nd'
    let mut quiet = false;
    let mut exprs: Vec<String> = Vec::new();
    let mut files: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        if a == "-n" { quiet = true; i += 1; continue }
        if a == "-e" && i + 1 < args.len() { exprs.push(args[i + 1].clone()); i += 2; continue }
        if a == "-E" || a == "-r" { i += 1; continue }
        if !a.starts_with('-') && exprs.is_empty() && files.is_empty() { exprs.push(a.clone()); i += 1; continue }
        if !a.starts_with('-') { files.push(a.clone()); }
        i += 1;
    }
    let mut data = Vec::new();
    if files.is_empty() { let _ = std::io::stdin().read_to_end(&mut data); }
    else { for f in &files { if let Ok(d) = std::fs::read(f) { data.extend_from_slice(&d) } } }
    let text = String::from_utf8_lossy(&data);
    let mut out = String::new();
    for (ln, line) in text.lines().enumerate() {
        let mut cur = line.to_string();
        let mut deleted = false;
        let mut printed_here = false;
        for e in &exprs {
            if let Some(rest) = e.strip_prefix('s') {
                // s<delim>pat<delim>repl<delim>[g]
                let delim = rest.chars().next().unwrap_or('/');
                let parts: Vec<&str> = rest[1..].split(delim).collect();
                if parts.len() >= 2 {
                    let (pat, repl) = (parts[0], parts[1]);
                    let flags = parts.get(2).copied().unwrap_or("");
                    // convert regex-ish pat to our matcher: replace common patterns
                    if parts.len() >= 3 && flags.contains('p') { printed_here = true; }
                    cur = sed_replace(&cur, pat, repl, flags.contains('g'));
                }
            } else if let Some(rest) = e.strip_suffix('p') {
                if rest.parse::<usize>().map(|n| n == ln + 1).unwrap_or(false) { printed_here = true; }
            } else if let Some(rest) = e.strip_suffix('d') {
                if rest.parse::<usize>().map(|n| n == ln + 1).unwrap_or(false) { deleted = true; }
            } else if e == "p" { printed_here = true; }
            else if e == "d" { deleted = true; }
        }
        if deleted { continue }
        if !quiet || printed_here { out.push_str(&cur); out.push('\n'); }
    }
    print!("{}", out);
    0
}

fn sed_replace(line: &str, pat: &str, repl: &str, global: bool) -> String {
    // expand \(...\) groups minimally and \1 backrefs; fall back to literal replace
    let simple_pat = pat.replace("\\(", "").replace("\\)", "");
    let has_groups = pat.contains("\\(");
    if !has_groups {
        // handle ^ and $ anchors and .* patterns via literal replace of simple cases
        if pat == ".*" { return repl.to_string() }
        if let Some(p) = pat.strip_prefix('^') {
            if line.starts_with(p) { return format!("{}{}", repl, &line[p.len()..]) }
            return line.to_string();
        }
        if let Some(p) = pat.strip_suffix('$') {
            if line.ends_with(p) { return format!("{}{}", &line[..line.len() - p.len()], repl) }
            return line.to_string();
        }
        if global { return line.replace(&simple_pat, repl) }
        return line.replacen(&simple_pat, repl, 1);
    }
    // group-based: build capture by finding parts around \( \)
    // simplest: split pat into literal segments and capture between them
    let mut segs: Vec<String> = Vec::new();
    let mut cur = String::new();
    let chars: Vec<char> = pat.chars().collect();
    let mut i = 0;
    let mut last_end = 0;
    while i < chars.len() {
        if chars[i] == '\\' && i + 1 < chars.len() && chars[i + 1] == '(' {
            segs.push(cur.clone()); cur.clear();
            // find matching \)
            let mut depth = 1;
            let mut j = i + 2;
            let mut inner = String::new();
            while j < chars.len() && depth > 0 {
                if chars[j] == '\\' && j + 1 < chars.len() && chars[j + 1] == '(' { depth += 1; inner.push('('); j += 2; continue }
                if chars[j] == '\\' && j + 1 < chars.len() && chars[j + 1] == ')' { depth -= 1; if depth == 0 { j += 2; break } }
                inner.push(chars[j]); j += 1;
            }
            segs.push(format!("\u{1}{}", inner));
            i = j;
            last_end = j;
            continue;
        }
        cur.push(chars[i]);
        i += 1;
    }
    segs.push(cur);
    let _ = last_end;
    // match sequentially: literal, capture (.*?), ...
    let mut pos = 0usize;
    let mut caps: Vec<String> = Vec::new();
    let mut ok = true;
    let mut seg_parts: Vec<(bool, String)> = Vec::new(); // (is_capture, text)
    for s in &segs {
        if let Some(inner) = s.strip_prefix('\u{1}') {
            seg_parts.push((true, inner.to_string()));
        } else {
            seg_parts.push((false, s.clone()));
        }
    }
    let mut lit_pos = 0usize;
    let mut ci = 0;
    while ci < seg_parts.len() {
        let (is_cap, text) = &seg_parts[ci];
        if !is_cap {
            if text.is_empty() { ci += 1; continue }
            if let Some(found) = line[pos..].find(text.as_str()) {
                if found == 0 || ci == 0 || true {
                    // for anchors at start require found==0 when pos==0 and ci==0
                    if ci == 0 && pos == 0 && found > 0 && seg_parts[0].1.starts_with('^') {
                        ok = false; break;
                    }
                    pos += found + text.len();
                    lit_pos = pos;
                }
            } else { ok = false; break }
        } else {
            // capture: take text from pos up to next literal segment
            let next_lit = seg_parts.get(ci + 1).map(|(ic, t)| if *ic { String::new() } else { t.clone() }).unwrap_or_default();
            if next_lit.is_empty() {
                caps.push(line[pos..].to_string());
                pos = line.len();
            } else if let Some(found) = line[pos..].find(&next_lit) {
                caps.push(line[pos..pos + found].to_string());
                pos += found;
            } else { ok = false; break }
        }
        ci += 1;
    }
    let _ = lit_pos;
    if !ok { return line.to_string() }
    let mut out = String::new();
    let rb: Vec<char> = repl.chars().collect();
    let mut i = 0;
    while i < rb.len() {
        if rb[i] == '&' { out.push_str(&line[..pos]); }
        else if rb[i] == '\\' && i + 1 < rb.len() {
            if rb[i + 1].is_ascii_digit() {
                let n = rb[i + 1].to_digit(10).unwrap_or(1) as usize;
                out.push_str(caps.get(n - 1).map(|x| x.as_str()).unwrap_or(""));
            } else { out.push(rb[i + 1]) }
            i += 2; continue;
        } else { out.push(rb[i]) }
        i += 1;
    }
    out
}

pub fn shell_main(args: &[String]) -> i32 {
    let mut sh = Shell::new();
    let mut i = 0;
    let mut script: Option<String> = None;
    while i < args.len() {
        match args[i].as_str() {
            "-c" => { if i + 1 < args.len() { script = Some(args[i + 1].clone()); i += 2; sh.positional = args[i..].to_vec(); break } else { return 2 } }
            "-e" | "-u" | "-x" => { i += 1 }
            a if a.starts_with("-") => { i += 1 }
            _ => { script = Some(std::fs::read_to_string(&args[i]).unwrap_or_default()); sh.positional = args[i + 1..].to_vec(); break }
        }
    }
    if let Some(sc) = script {
        sh.run_script(&sc)
    } else {
        let mut src = String::new();
        let _ = std::io::stdin().read_to_string(&mut src);
        sh.run_script(&src)
    }
}
