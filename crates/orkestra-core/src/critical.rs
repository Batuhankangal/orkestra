//! Critical work list (kritik iş listesi, INT-007, MIMARI §5a). The list is data
//! (`registry/critical.toml`); this module loads it, splits a shell command into its parts and
//! matches the parts against the rules.
//!
//! Shell command splitting: a chain (`;`, `&&`, `||`, `&`, newline), a pipe, a command
//! substitution (`$(..)`, back ticks), a script block (`{ .. }`), quotes and a nested shell call
//! (`bash -c`, `powershell -Command`, `powershell -EncodedCommand`, `cmd /c`, `eval`, `iex`) are
//! taken apart, and every part is looked at on its own. A wrapper (`sudo`, `env`, `xargs`, `wsl`,
//! ...) and an `NAME=value` prefix are removed. A nested call the splitter cannot read (a command
//! given by a variable, a broken encoded command, a shell that reads its commands from the
//! standard input, a call nested too deep) becomes the part `@@unresolved`, which the list
//! catches with the rule `cozulemeyen.ic-ici`.

use crate::text::Text;
use regex::Regex;
use serde::Deserialize;

pub const CRITICAL_FILE: &str = include_str!("../registry/critical.toml");

/// Part text the splitter emits for a nested call it cannot read.
pub const UNRESOLVED: &str = "@@unresolved";
const MAX_DEPTH: usize = 8;
const MAX_COMMAND: usize = 64 * 1024;

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CategorySpec {
    pub id: String,
    pub title: Text,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RuleSpec {
    pub id: String,
    pub category: String,
    /// Open string: shell, file, connector today; a screen action may come later.
    pub kind: String,
    pub title: Text,
    pub pattern: String,
    pub example: String,
    pub negative: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CriticalFile {
    category: Vec<CategorySpec>,
    rule: Vec<RuleSpec>,
}

/// A rule of the user (`permissions.critical.extra`).
#[derive(Clone, Debug)]
pub struct UserRule {
    pub kind: String,
    pub pattern: String,
}

#[derive(Clone, Debug)]
pub struct CriticalHit {
    pub rule_id: String,
    pub category: String,
    pub title: Text,
    /// The part of the command (or the path, or the tool name) the rule caught.
    pub matched: String,
}

struct Compiled {
    spec: RuleSpec,
    re: Regex,
}

pub struct CriticalList {
    pub categories: Vec<CategorySpec>,
    rules: Vec<Compiled>,
}

fn compile(pattern: &str) -> Result<Regex, String> {
    Regex::new(&format!("(?i){pattern}")).map_err(|e| e.to_string())
}

impl CriticalList {
    pub fn load_from(src: &str) -> anyhow::Result<CriticalList> {
        let f: CriticalFile = toml::from_str(src).map_err(|e| anyhow::anyhow!("critical.toml: {e}"))?;
        let mut rules = Vec::new();
        for r in f.rule {
            let re = compile(&r.pattern).map_err(|e| anyhow::anyhow!("critical.toml: rule {}: {e}", r.id))?;
            if !f.category.iter().any(|c| c.id == r.category) {
                anyhow::bail!("critical.toml: rule {} names unknown category {}", r.id, r.category);
            }
            rules.push(Compiled { spec: r, re });
        }
        Ok(CriticalList { categories: f.category, rules })
    }

    pub fn load() -> anyhow::Result<CriticalList> {
        Self::load_from(CRITICAL_FILE)
    }

    pub fn rules(&self) -> impl Iterator<Item = &RuleSpec> {
        self.rules.iter().map(|c| &c.spec)
    }

    pub fn category_ids(&self) -> Vec<String> {
        self.categories.iter().map(|c| c.id.clone()).collect()
    }

    /// First rule of kind `kind` (not in a disabled category) that catches `text`.
    fn match_text(&self, kind: &str, text: &str, disabled: &[String]) -> Option<CriticalHit> {
        self.rules
            .iter()
            .filter(|c| c.spec.kind == kind && !disabled.contains(&c.spec.category))
            .find(|c| c.re.is_match(text))
            .map(|c| CriticalHit { rule_id: c.spec.id.clone(), category: c.spec.category.clone(), title: c.spec.title.clone(), matched: text.to_string() })
    }

    /// Looks at every part of a shell command. `disabled` = categories the user turned off.
    pub fn check_shell(&self, command: &str, disabled: &[String], extra: &[UserRule]) -> Option<CriticalHit> {
        let parts = shell_parts(command);
        for part in &parts {
            if let Some(h) = self.match_text("shell", part, disabled) {
                return Some(h);
            }
            if let Some(h) = user_hit("shell", part, extra) {
                return Some(h);
            }
        }
        None
    }

    /// A file tool's path (`\` is read as `/`).
    pub fn check_file(&self, path: &str, disabled: &[String], extra: &[UserRule]) -> Option<CriticalHit> {
        let p = path.replace('\\', "/");
        self.match_text("file", &p, disabled).or_else(|| user_hit("file", &p, extra))
    }

    /// A connector tool's name.
    pub fn check_connector(&self, tool: &str, disabled: &[String], extra: &[UserRule]) -> Option<CriticalHit> {
        self.match_text("connector", tool, disabled).or_else(|| user_hit("connector", tool, extra))
    }

    /// Any kind (a future kind such as a screen action): the rules of `kind` against `text`.
    pub fn check_kind(&self, kind: &str, text: &str, disabled: &[String], extra: &[UserRule]) -> Option<CriticalHit> {
        match kind {
            "shell" => self.check_shell(text, disabled, extra),
            "file" => self.check_file(text, disabled, extra),
            _ => self.match_text(kind, text, disabled).or_else(|| user_hit(kind, text, extra)),
        }
    }
}

fn user_hit(kind: &str, text: &str, extra: &[UserRule]) -> Option<CriticalHit> {
    extra.iter().filter(|u| u.kind == kind).find(|u| compile(&u.pattern).map(|r| r.is_match(text)).unwrap_or(false)).map(|u| CriticalHit {
        rule_id: "kullanici.kural".to_string(),
        category: "kullanici".to_string(),
        title: Text { tr: format!("Kullanıcı kuralı: {}", u.pattern), en: format!("User rule: {}", u.pattern) },
        matched: text.to_string(),
    })
}

/// Parses `permissions.critical.extra`: one rule per line, `kind: pattern` (kind = shell, file,
/// tool or any other word); a line without a kind is a shell rule. Empty lines and lines that
/// start with `#` are skipped. A pattern that is not a valid regex is an error with its line.
pub fn parse_user_rules(text: &str) -> Result<Vec<UserRule>, String> {
    let mut out = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let l = line.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let (kind, pattern) = match l.split_once(':') {
            Some((k, rest)) if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') && !rest.starts_with('/') && !rest.starts_with('\\') => {
                let k = if k == "tool" { "connector" } else { k };
                (k.to_string(), rest.trim().to_string())
            }
            _ => ("shell".to_string(), l.to_string()),
        };
        if pattern.is_empty() {
            return Err(format!("line {}: the pattern is empty", i + 1));
        }
        compile(&pattern).map_err(|e| format!("line {}: not a valid pattern: {e}", i + 1))?;
        out.push(UserRule { kind, pattern });
    }
    Ok(out)
}

// ------------------------------------------------------------------ shell splitting

/// Every part of `command`, each as a normalised text: program name (lower case, no path, no
/// `.exe`) and its arguments, quotes removed. Nested calls are expanded. Unreadable nested calls
/// give [`UNRESOLVED`].
pub fn shell_parts(command: &str) -> Vec<String> {
    let mut out = Vec::new();
    if command.len() > MAX_COMMAND {
        out.push(UNRESOLVED.to_string());
        return out;
    }
    split_into(command, 0, &mut out);
    out
}

fn split_into(command: &str, depth: usize, out: &mut Vec<String>) {
    if depth > MAX_DEPTH {
        out.push(UNRESOLVED.to_string());
        return;
    }
    let (segments, nested) = tokenize(command);
    for n in nested {
        split_into(&n, depth + 1, out);
    }
    for seg in segments {
        handle_segment(seg, depth, out);
    }
}

/// Splits into segments (each a list of unquoted tokens). Also returns the texts of command
/// substitutions found inside double quotes.
#[allow(unused_assignments)]
fn tokenize(src: &str) -> (Vec<Vec<String>>, Vec<String>) {
    let chars: Vec<char> = src.chars().collect();
    let mut segments: Vec<Vec<String>> = Vec::new();
    let mut nested: Vec<String> = Vec::new();
    let mut cur: Vec<String> = Vec::new();
    let mut tok = String::new();
    let mut has_tok = false;
    let mut i = 0;
    macro_rules! end_tok {
        () => {
            if has_tok {
                cur.push(std::mem::take(&mut tok));
                has_tok = false;
            }
        };
    }
    macro_rules! end_seg {
        () => {
            end_tok!();
            if !cur.is_empty() {
                segments.push(std::mem::take(&mut cur));
            }
        };
    }
    while i < chars.len() {
        let c = chars[i];
        match c {
            '\'' => {
                // Single quotes: literal up to the next one.
                has_tok = true;
                i += 1;
                while i < chars.len() && chars[i] != '\'' {
                    tok.push(chars[i]);
                    i += 1;
                }
                i += 1;
            }
            '"' => {
                has_tok = true;
                i += 1;
                let mut inner = String::new();
                while i < chars.len() && chars[i] != '"' {
                    if chars[i] == '\\' && i + 1 < chars.len() && (chars[i + 1] == '"' || chars[i + 1] == '\\') {
                        inner.push(chars[i + 1]);
                        i += 2;
                        continue;
                    }
                    if chars[i] == '`' && i + 1 < chars.len() && chars[i + 1] == '"' {
                        // PowerShell escape of a quote.
                        inner.push('"');
                        i += 2;
                        continue;
                    }
                    inner.push(chars[i]);
                    i += 1;
                }
                i += 1;
                nested.extend(substitutions(&inner));
                tok.push_str(&inner);
            }
            '`' => {
                // Outside quotes a back tick starts a command substitution (bash) or escapes the
                // next character (PowerShell); both are read as a part boundary.
                end_seg!();
                i += 1;
            }
            ';' | '&' | '|' | '\n' | '\r' | '(' | ')' | '{' | '}' => {
                end_seg!();
                i += 1;
            }
            c if c.is_whitespace() => {
                end_tok!();
                i += 1;
            }
            '^' => {
                // cmd escape: the next character is literal.
                has_tok = true;
                if i + 1 < chars.len() {
                    tok.push(chars[i + 1]);
                }
                i += 2;
            }
            _ => {
                has_tok = true;
                tok.push(c);
                i += 1;
            }
        }
    }
    end_seg!();
    (segments, nested)
}

/// Texts of `$(..)` and back tick substitutions inside a double quoted string.
fn substitutions(s: &str) -> Vec<String> {
    let chars: Vec<char> = s.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() && chars[i + 1] == '(' {
            let mut depth = 1;
            let mut j = i + 2;
            let mut inner = String::new();
            while j < chars.len() {
                match chars[j] {
                    '(' => depth += 1,
                    ')' => {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                    _ => {}
                }
                inner.push(chars[j]);
                j += 1;
            }
            out.push(inner);
            i = j + 1;
        } else if chars[i] == '`' {
            let mut j = i + 1;
            let mut inner = String::new();
            while j < chars.len() && chars[j] != '`' {
                inner.push(chars[j]);
                j += 1;
            }
            out.push(inner);
            i = j + 1;
        } else {
            i += 1;
        }
    }
    out
}

fn program_name(tok: &str) -> String {
    let base = tok.rsplit(['/', '\\']).next().unwrap_or(tok).to_lowercase();
    for ext in [".exe", ".cmd", ".bat", ".com", ".ps1"] {
        if let Some(b) = base.strip_suffix(ext) {
            return b.to_string();
        }
    }
    base
}

fn is_assignment(t: &str) -> bool {
    match t.split_once('=') {
        Some((k, _)) => !k.is_empty() && k.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
        None => false,
    }
}

/// Wrapper programs: the real command follows. Value: the flags of the wrapper that take a value.
fn wrapper_flags(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "sudo" | "doas" => Some(&["-u", "-g", "-c", "-h", "-p", "-r", "-t", "-d"]),
        "env" => Some(&["-u", "-c", "-s"]),
        "command" | "builtin" | "exec" | "nohup" | "time" | "setsid" | "stdbuf" | "call" | "start" | "xargs" | "nice" | "ionice" | "timeout" | "wsl" | "busybox" | "chroot" | "unbuffer" => {
            Some(match name {
                "wsl" => &["-d", "--distribution", "-u", "--user", "--cd"],
                "nice" => &["-n"],
                "xargs" => &["-n", "-i", "-l", "-p", "-s", "-d", "-a", "-i{}"],
                "ionice" => &["-c", "-n", "-p"],
                "stdbuf" => &["-i", "-o", "-e"],
                "start" => &["/d"],
                _ => &[],
            })
        }
        _ => None,
    }
}

fn is_posix_shell(n: &str) -> bool {
    matches!(n, "bash" | "sh" | "zsh" | "dash" | "ksh" | "fish" | "ash" | "csh" | "tcsh")
}

fn is_powershell(n: &str) -> bool {
    matches!(n, "powershell" | "pwsh" | "powershell_ise")
}

/// `-c`, `-lc`, `-ic`, `-ec` ... (bash family).
fn is_c_flag(t: &str) -> bool {
    t.len() >= 2 && t.starts_with('-') && !t.starts_with("--") && t[1..].chars().all(|c| c.is_ascii_alphabetic()) && t[1..].contains('c')
}

#[derive(PartialEq)]
enum PsFlag {
    Command,
    Encoded,
    File,
    Other,
}

/// A PowerShell parameter, abbreviations included (`-c`, `-com`, `-enc`, `-ec`, `-f`).
fn ps_flag(t: &str) -> PsFlag {
    let l = t.to_lowercase();
    let Some(rest) = l.strip_prefix('-').or_else(|| l.strip_prefix('/')) else { return PsFlag::Other };
    if rest.is_empty() {
        return PsFlag::Other;
    }
    if "command".starts_with(rest) {
        PsFlag::Command
    } else if "encodedcommand".starts_with(rest) || rest == "ec" {
        PsFlag::Encoded
    } else if "file".starts_with(rest) {
        PsFlag::File
    } else {
        PsFlag::Other
    }
}

/// A command position that holds a variable (`$x`, `${x}`, `%x%`).
fn unresolved_var(s: &str) -> bool {
    let t = s.trim_start();
    (t.starts_with('$') && t.len() > 1) || (t.starts_with('%') && t.len() > 1)
}

fn handle_segment(mut toks: Vec<String>, depth: usize, out: &mut Vec<String>) {
    // Leading NAME=value assignments.
    while toks.first().is_some_and(|t| is_assignment(t)) {
        toks.remove(0);
    }
    // PowerShell dot sourcing.
    while toks.len() > 1 && toks[0] == "." {
        toks.remove(0);
    }
    // Wrappers, to a fixed point.
    let mut guard = 0;
    loop {
        guard += 1;
        let Some(first) = toks.first() else { return };
        let name = program_name(first);
        let Some(value_flags) = wrapper_flags(&name) else { break };
        if guard > 16 {
            out.push(UNRESOLVED.to_string());
            return;
        }
        toks.remove(0);
        if name == "env" {
            while toks.first().is_some_and(|t| is_assignment(t) || t.starts_with('-')) {
                let t = toks.remove(0);
                if value_flags.contains(&t.as_str()) && !toks.is_empty() {
                    toks.remove(0);
                }
            }
            continue;
        }
        // `timeout 5 cmd`: the duration is not a command.
        if name == "timeout" {
            while toks.first().is_some_and(|t| t.starts_with('-')) {
                toks.remove(0);
            }
            if toks.first().is_some_and(|t| t.chars().next().is_some_and(|c| c.is_ascii_digit())) {
                toks.remove(0);
            }
            continue;
        }
        while toks.first().is_some_and(|t| t.starts_with('-') || (name == "start" && t.starts_with('/'))) {
            let t = toks.remove(0);
            if t == "--" {
                break;
            }
            if value_flags.contains(&t.to_lowercase().as_str()) && !toks.is_empty() {
                toks.remove(0);
            }
        }
        if name == "start" && toks.first().is_some_and(|t| t.is_empty()) {
            toks.remove(0);
        }
    }
    let Some(first) = toks.first().cloned() else { return };
    let name = program_name(&first);
    // `$(` leaves a lone `$`; a PowerShell assignment (`$x = ..`) is no command.
    if first == "$" || (first.starts_with('$') && args_first_is_assign(&toks)) {
        return;
    }
    // A command given by a variable.
    if unresolved_var(&first) {
        out.push(UNRESOLVED.to_string());
        return;
    }
    let args: Vec<String> = toks[1..].to_vec();
    // eval / Invoke-Expression: the arguments are a command text.
    if matches!(name.as_str(), "eval" | "iex" | "invoke-expression") {
        let joined = args.join(" ");
        if joined.trim().is_empty() || unresolved_var(&joined) || joined.contains('$') {
            out.push(UNRESOLVED.to_string());
        } else {
            split_into(&joined, depth + 1, out);
        }
        return;
    }
    if is_posix_shell(&name) {
        let mut idx = None;
        for (i, a) in args.iter().enumerate() {
            if a == "--" {
                break;
            }
            if is_c_flag(a) {
                idx = Some(i);
                break;
            }
            if !a.starts_with('-') {
                break;
            }
        }
        match idx {
            Some(i) => match args.get(i + 1) {
                Some(cmd) => split_into(cmd, depth + 1, out),
                None => out.push(UNRESOLVED.to_string()),
            },
            None => {
                // A shell with no script file reads its commands from the standard input.
                if args.iter().all(|a| a.starts_with('-')) && !args.iter().any(|a| matches!(a.as_str(), "--version" | "--help" | "-version" | "-h")) {
                    out.push(UNRESOLVED.to_string());
                }
            }
        }
        out.push(render(&name, &args));
        return;
    }
    if is_powershell(&name) {
        let mut found = false;
        for (i, a) in args.iter().enumerate() {
            match ps_flag(a) {
                PsFlag::Encoded => {
                    match args.get(i + 1).and_then(|b| decode_utf16_base64(b)) {
                        Some(text) => split_into(&text, depth + 1, out),
                        None => out.push(UNRESOLVED.to_string()),
                    }
                    found = true;
                    break;
                }
                PsFlag::Command => {
                    let rest = args[i + 1..].join(" ");
                    if rest.trim().is_empty() || unresolved_var(&rest) {
                        out.push(UNRESOLVED.to_string());
                    } else {
                        split_into(&rest, depth + 1, out);
                    }
                    found = true;
                    break;
                }
                PsFlag::File => {
                    found = true;
                    break;
                }
                PsFlag::Other => {}
            }
        }
        if !found {
            // No -Command and no -File: the arguments that are not parameters are the command.
            let mut rest: Vec<&str> = Vec::new();
            let mut skip = false;
            for a in &args {
                if !rest.is_empty() {
                    rest.push(a);
                } else if skip {
                    skip = false;
                } else if a.starts_with('-') {
                    let l = a.to_lowercase();
                    skip = ["-executionpolicy", "-ep", "-windowstyle", "-w", "-version", "-psconsolefile", "-inputformat", "-outputformat", "-configurationname", "-workingdirectory", "-wd", "-custompipename"].contains(&l.as_str());
                } else {
                    rest.push(a);
                }
            }
            if !rest.is_empty() {
                split_into(&rest.join(" "), depth + 1, out);
            }
        }
        out.push(render(&name, &args));
        return;
    }
    if name == "cmd" || name == "cmd1" {
        if let Some(i) = args.iter().position(|a| matches!(a.to_lowercase().as_str(), "/c" | "/k" | "/r" | "-c")) {
            let rest = args[i + 1..].join(" ");
            if rest.trim().is_empty() || unresolved_var(&rest) {
                out.push(UNRESOLVED.to_string());
            } else {
                split_into(&rest, depth + 1, out);
            }
        }
        out.push(render(&name, &args));
        return;
    }
    out.push(render(&name, &args));
}

fn args_first_is_assign(toks: &[String]) -> bool {
    toks.get(1).is_some_and(|t| t.starts_with('=') || t.starts_with("+=") || t.starts_with("-="))
        || toks[0].contains('=')
}

fn render(name: &str, args: &[String]) -> String {
    let mut s = name.to_string();
    for a in args {
        s.push(' ');
        s.push_str(a);
    }
    s
}

/// Base64 of UTF-16LE text (PowerShell `-EncodedCommand`). None when it is not valid.
fn decode_utf16_base64(s: &str) -> Option<String> {
    let mut bytes = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    for c in s.trim().trim_end_matches('=').chars() {
        let v = match c {
            'A'..='Z' => c as u32 - 'A' as u32,
            'a'..='z' => c as u32 - 'a' as u32 + 26,
            '0'..='9' => c as u32 - '0' as u32 + 52,
            '+' => 62,
            '/' => 63,
            _ => return None,
        };
        acc = (acc << 6) | v;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push(((acc >> bits) & 0xff) as u8);
        }
    }
    if bytes.is_empty() || bytes.len() % 2 != 0 {
        return None;
    }
    let units: Vec<u16> = bytes.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16(&units).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    pub fn encode_utf16_base64(s: &str) -> String {
        let bytes: Vec<u8> = s.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for ch in bytes.chunks(3) {
            let n = (ch[0] as u32) << 16 | (*ch.get(1).unwrap_or(&0) as u32) << 8 | *ch.get(2).unwrap_or(&0) as u32;
            out.push(T[(n >> 18) as usize & 63] as char);
            out.push(T[(n >> 12) as usize & 63] as char);
            out.push(if ch.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
            out.push(if ch.len() > 2 { T[n as usize & 63] as char } else { '=' });
        }
        out
    }

    #[test]
    fn base64_round_trip() {
        let e = encode_utf16_base64("Remove-Item -Recurse x");
        assert_eq!(decode_utf16_base64(&e).unwrap(), "Remove-Item -Recurse x");
        assert!(decode_utf16_base64("***").is_none());
    }

    #[test]
    fn chain_and_quotes_split() {
        let p = shell_parts("echo hi; rm -rf x && ls | wc");
        assert_eq!(p, ["echo hi", "rm -rf x", "ls", "wc"]);
        assert_eq!(shell_parts(r#"r"m" -rf 'a b'"#), ["rm -rf a b"]);
    }
}
