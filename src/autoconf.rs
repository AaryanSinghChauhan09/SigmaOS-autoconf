//! Autoconf model: `configure.ac` directive extraction, `.m4` macro
//! registry, and `config.h.in` template handling.
//!
//! Faithful subset: AC_INIT, AC_ARG_ENABLE/AC_ARG_WITH options,
//! AC_DEFINE/AC_DEFINE_UNQUOTED/AC_SUBST symbol collection,
//! AM_CONDITIONAL, AC_CHECK_* probes, and AC_DEFUN macro discovery.

use std::collections::BTreeMap;

/// A configure option from AC_ARG_ENABLE / AC_ARG_WITH.
#[derive(Debug, Clone, PartialEq)]
pub struct ConfigureOption {
    /// "enable" or "with".
    pub kind: OptionKind,
    pub name: String,
    /// help string.
    pub help: String,
    /// default action: enable/disable/with/without/auto.
    pub default: Option<DefaultAction>,
    /// AS_HELP_STRING-composed or plain.
    pub raw_default: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OptionKind {
    Enable,
    With,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultAction {
    Enable,
    Disable,
    With,
    Without,
    Auto,
    Yes,
    No,
}

impl DefaultAction {
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s.trim() {
            "enable" => Self::Enable,
            "disable" => Self::Disable,
            "with" => Self::With,
            "without" => Self::Without,
            "auto" => Self::Auto,
            "yes" => Self::Yes,
            "no" => Self::No,
            _ => return None,
        })
    }
}

/// Parsed configure.ac.
#[derive(Debug, Clone, Default)]
pub struct ConfigureAc {
    /// AC_INIT(package, version [, bug-report [, tar-name]]).
    pub package: Option<String>,
    pub version: Option<String>,
    pub bug_report: Option<String>,
    pub tar_name: Option<String>,
    /// AC_INIT-registered options.
    pub options: Vec<ConfigureOption>,
    /// Symbols destined for config.h (AC_DEFINE*).
    pub defines: Vec<Define>,
    /// AM_CONDITIONAL names.
    pub conditionals: Vec<String>,
    /// AC_SUBST variable names.
    pub subst_vars: Vec<String>,
    /// AC_CHECK_HEADERS / AC_CHECK_FUNCS / AC_CHECK_LIBS probes.
    pub checks: Vec<Check>,
    /// AC_CONFIG_FILES outputs.
    pub config_files: Vec<String>,
    /// AC_CONFIG_HEADERS inputs.
    pub config_headers: Vec<String>,
    /// Required autoconf version (AC_PREREQ / AC_INIT 3rd arg style).
    pub prereq: Option<String>,
}

/// An AC_DEFINE-family entry.
#[derive(Debug, Clone, PartialEq)]
pub struct Define {
    pub name: String,
    /// Optional value (unquoted macro body).
    pub value: Option<String>,
    /// Description comment → becomes config.h.in comment.
    pub description: Option<String>,
    /// undef-style: AC_DEFINE_UNQUOTED etc. kept via `quoted` flag.
    pub quoted: bool,
    /// Header guard name when 4-arg form used.
    pub header: Option<String>,
}

/// A probe macro invocation.
#[derive(Debug, Clone, PartialEq)]
pub struct Check {
    pub kind: CheckKind,
    pub target: String,
    /// Optional action-if-found / action-if-not-found bodies (raw).
    pub if_found: Option<String>,
    pub if_not_found: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CheckKind {
    Header,
    Func,
    Lib,
    Type,
    StructMember,
    Program,
    CompilerFlag,
}

/// Extract top-level macro invocations from configure.ac text.
/// Handles line continuations (backslash-newline) and dnl comments.
pub fn parse_configure_ac(text: &str) -> ConfigureAc {
    let mut ac = ConfigureAc::default();
    // strip dnl comments, then scan the whole stream for balanced
    // NAME(...) invocations (m4 allows args to span lines without \)
    let mut buf = String::new();
    for raw in text.lines() {
        buf.push_str(strip_dnl(raw));
        buf.push('\n');
    }
    let b = buf.as_bytes();
    let mut pos = 0usize;
    while pos < b.len() {
        // skip whitespace and # comments
        while pos < b.len() {
            match b[pos] {
                b' ' | b'\t' | b'\n' | b'\r' => pos += 1,
                b'#' => {
                    while pos < b.len() && b[pos] != b'\n' {
                        pos += 1;
                    }
                }
                _ => break,
            }
        }
        // read identifier
        let start = pos;
        while pos < b.len() && (b[pos].is_ascii_alphanumeric() || b[pos] == b'_') {
            pos += 1;
        }
        if pos == start {
            pos += 1; // skip stray char
            continue;
        }
        let name = &buf[start..pos];
        // skip ws
        while pos < b.len() && b[pos].is_ascii_whitespace() {
            pos += 1;
        }
        if pos >= b.len() || b[pos] != b'(' {
            continue; // bare token — not a call
        }
        pos += 1;
        // capture balanced parens; ignore parens inside [..] quotes
        let inner_start = pos;
        let mut depth = 1i32;
        let mut bdepth = 0i32;
        let mut in_dq = false;
        while pos < b.len() {
            let c = b[pos];
            if in_dq {
                if c == b'"' {
                    in_dq = false;
                }
                pos += 1;
                continue;
            }
            match c {
                b'"' => in_dq = true,
                b'[' => bdepth += 1,
                b']' => bdepth -= 1,
                b'(' if bdepth == 0 => depth += 1,
                b')' if bdepth == 0 => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                _ => {}
            }
            pos += 1;
        }
        let inner = &buf[inner_start..pos.min(buf.len())];
        if pos < b.len() {
            pos += 1; // consume ')'
        }
        process_macro(&mut ac, name, inner);
    }
    ac
}

fn strip_dnl(line: &str) -> &str {
    // dnl comments run to EOL
    match line.find("dnl") {
        Some(i) if i == 0 || line[..i].chars().all(|c| c.is_whitespace()) => "",
        Some(i) => {
            // dnl only at start of token
            let before = &line[..i];
            if before.ends_with(char::is_whitespace) || before.is_empty() {
                &line[..i]
            } else {
                line
            }
        }
        None => line,
    }
}

/// Split a macro call's arguments respecting nested parens and quotes.
pub fn split_args(s: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut in_quote = false;
    let mut quote_ch = '"';
    let chars = s.chars().peekable();
    for c in chars {
        match c {
            '"' | '\'' => {
                if !in_quote {
                    in_quote = true;
                    quote_ch = c;
                    cur.push(c);
                } else if c == quote_ch {
                    in_quote = false;
                    cur.push(c);
                } else {
                    cur.push(c);
                }
            }
            '(' | '[' if !in_quote => {
                depth += 1;
                cur.push(c);
            }
            ')' | ']' if !in_quote => {
                depth -= 1;
                cur.push(c);
            }
            ',' if depth == 0 && !in_quote => {
                args.push(cur.trim().to_string());
                cur.clear();
            }
            _ => cur.push(c),
        }
    }
    if !cur.trim().is_empty() {
        args.push(cur.trim().to_string());
    }
    args
}

fn unquote_arg(s: &str) -> String {
    let s = s.trim();
    if (s.starts_with('"') && s.ends_with('"')) || (s.starts_with('[') && s.ends_with(']')) {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

/// Flatten args: unquote each and split on whitespace (autoconf file
/// lists and check targets are space-separated inside [..]).
fn word_args(args: &[String]) -> Vec<String> {
    args.iter()
        .flat_map(|a| {
            unquote_arg(a)
                .split_whitespace()
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn process_macro(ac: &mut ConfigureAc, name: &str, args_raw: &str) {
    let args = split_args(args_raw);
    let arg = |i: usize| args.get(i).map(|s| unquote_arg(s)).unwrap_or_default();
    match name {
        "AC_INIT" => {
            ac.package = Some(arg(0));
            ac.version = Some(arg(1));
            if !arg(2).is_empty() {
                ac.bug_report = Some(arg(2));
            }
            if !arg(3).is_empty() {
                ac.tar_name = Some(arg(3));
            }
        }
        "AC_PREREQ" => ac.prereq = Some(arg(0)),
        "AC_ARG_ENABLE" => {
            if let Some(o) = parse_option(OptionKind::Enable, &args) {
                ac.options.push(o);
            }
        }
        "AC_ARG_WITH" => {
            if let Some(o) = parse_option(OptionKind::With, &args) {
                ac.options.push(o);
            }
        }
        "AC_DEFINE" | "AC_DEFINE_UNQUOTED" => {
            if !args.is_empty() {
                ac.defines.push(Define {
                    name: arg(0),
                    value: if args.len() > 1 && !arg(1).is_empty() {
                        Some(arg(1))
                    } else {
                        None
                    },
                    description: if args.len() > 2 { Some(arg(2)) } else { None },
                    quoted: name == "AC_DEFINE",
                    header: None,
                });
            }
        }
        "AH_TEMPLATE" | "AH_VERBATIM" => {
            if !args.is_empty() {
                ac.defines.push(Define {
                    name: arg(0),
                    value: None,
                    description: None,
                    quoted: false,
                    header: None,
                });
            }
        }
        "AM_CONDITIONAL" => {
            if !args.is_empty() {
                ac.conditionals.push(arg(0));
            }
        }
        "AC_SUBST" => {
            for a in &args {
                ac.subst_vars.push(unquote_arg(a));
            }
        }
        "AC_CHECK_HEADERS" => {
            for h in word_args(&args) {
                ac.checks.push(Check {
                    kind: CheckKind::Header,
                    target: h,
                    if_found: None,
                    if_not_found: None,
                });
            }
        }
        "AC_CHECK_FUNCS" => {
            for f in word_args(&args) {
                ac.checks.push(Check {
                    kind: CheckKind::Func,
                    target: f,
                    if_found: None,
                    if_not_found: None,
                });
            }
        }
        "AC_CHECK_LIBS" => {
            // all args but the last are libraries; last is the function
            let mut libs = word_args(&args);
            libs.pop();
            for l in libs {
                ac.checks.push(Check {
                    kind: CheckKind::Lib,
                    target: l,
                    if_found: None,
                    if_not_found: None,
                });
            }
        }
        "AC_CHECK_TYPES" | "AC_CHECK_TYPE" => {
            for t in word_args(&args) {
                ac.checks.push(Check {
                    kind: CheckKind::Type,
                    target: t,
                    if_found: None,
                    if_not_found: None,
                });
            }
        }
        "AC_CHECK_MEMBER" | "AC_CHECK_MEMBERS" => {
            for m in word_args(&args) {
                ac.checks.push(Check {
                    kind: CheckKind::StructMember,
                    target: m,
                    if_found: None,
                    if_not_found: None,
                });
            }
        }
        "AC_CHECK_PROG" | "AC_CHECK_PROGS" => {
            for p in word_args(&args) {
                ac.checks.push(Check {
                    kind: CheckKind::Program,
                    target: p,
                    if_found: None,
                    if_not_found: None,
                });
            }
        }
        "AC_CONFIG_FILES" => {
            for f in word_args(&args) {
                ac.config_files.push(f);
            }
        }
        "AC_CONFIG_HEADERS" => {
            for h in word_args(&args) {
                ac.config_headers.push(h);
            }
        }
        _ => {}
    }
}

fn parse_option(kind: OptionKind, args: &[String]) -> Option<ConfigureOption> {
    let name = unquote_arg(args.first()?)
        .trim_start_matches("--enable=")
        .trim_start_matches("--with=")
        .to_string();
    if name.is_empty() {
        return None;
    }
    let help = args.get(1).map(|s| unquote_arg(s)).unwrap_or_default();
    let default = args.get(3).and_then(|s| {
        // `[--enable-FEATURE[=ARG]]` or `[yes|no|auto]`
        let s = s.trim();
        let inner = if s.starts_with('[') && s.ends_with(']') {
            &s[1..s.len() - 1]
        } else {
            s
        };
        // take last word-ish token
        inner
            .split(|c: char| c.is_whitespace() || c == '=' || c == ']')
            .rfind(|t| !t.is_empty())
            .and_then(DefaultAction::parse)
    });
    Some(ConfigureOption {
        kind,
        name,
        help,
        default,
        raw_default: args.get(3).cloned(),
    })
}

// ---------- .m4 macro registry ----------

/// An m4 macro definition file.
#[derive(Debug, Clone)]
pub struct M4File {
    pub path: String,
    /// macro name -> definition body (raw m4).
    pub macros: BTreeMap<String, String>,
}

/// Extract `m4_define([NAME], [body])` / `AC_DEFUN([NAME], [body])`
/// definitions from an .m4 file.
pub fn parse_m4(text: &str) -> BTreeMap<String, String> {
    let mut macros = BTreeMap::new();
    let logical = text.replace("\\\n", " ");
    for m in ["m4_define", "m4_defun", "AC_DEFUN", "AC_DEFUN_ONCE"] {
        let mut rest = logical.as_str();
        while let Some(pos) = rest.find(&format!("{m}(")) {
            let after = &rest[pos + m.len()..];
            if let Some((name, body)) = extract_m4_args(after) {
                macros.insert(name, body);
            }
            rest = &rest[pos + m.len()..];
        }
    }
    macros
}

/// Given text starting at `([name], [body])`, extract name and first arg body.
fn extract_m4_args(s: &str) -> Option<(String, String)> {
    let s = s.trim_start().strip_prefix('(')?;
    // parse first bracketed/quoted arg
    let (name, rest) = read_arg(s)?;
    let rest = rest.trim_start();
    // expect ',' then body arg
    let rest = rest.strip_prefix(',')?.trim_start();
    let (body, _) = read_arg(rest)?;
    Some((name, body))
}

/// Read one m4 argument: [..], `..', "..", or bare token.
fn read_arg(s: &str) -> Option<(String, &str)> {
    let s = s.trim_start();
    if s.is_empty() {
        return None;
    }
    let bytes = s.as_bytes();
    match bytes[0] {
        b'[' => {
            // bracketed: find matching ] (m4 quotes nest)
            let mut depth = 1;
            let mut i = 1;
            while i < s.len() && depth > 0 {
                match bytes[i] {
                    b'[' => depth += 1,
                    b']' => depth -= 1,
                    _ => {}
                }
                i += 1;
            }
            if depth != 0 {
                return None;
            }
            Some((s[1..i - 1].to_string(), &s[i..]))
        }
        b'`' | b'"' | b'\'' => {
            let quote = bytes[0];
            let close = match quote {
                b'`' => b'\'',
                b'"' => b'"',
                _ => b'\'',
            };
            let mut i = 1;
            while i < s.len() {
                if bytes[i] == close {
                    break;
                }
                i += 1;
            }
            if i >= s.len() {
                return None;
            }
            Some((s[1..i].to_string(), &s[i + 1..]))
        }
        _ => {
            // bare token to ',' or ')'
            let end = s.find([',', ')']).unwrap_or(s.len());
            Some((s[..end].trim().to_string(), &s[end..]))
        }
    }
}

// ---------- config.h.in template ----------

/// A `#undef`/`#define` template entry.
#[derive(Debug, Clone, PartialEq)]
pub struct TemplateEntry {
    /// Symbol name.
    pub name: String,
    /// `#undef NAME` vs `#define NAME value`.
    pub kind: TemplateKind,
    /// Optional default value in template.
    pub value: Option<String>,
    /// Description comment above.
    pub description: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TemplateKind {
    Undef,
    Define,
    Verbatim,
}

/// Parse a `config.h.in` (autoheader template).
pub fn parse_config_h_in(text: &str) -> Vec<TemplateEntry> {
    let mut out = Vec::new();
    let mut pending_comment: Option<String> = None;
    for raw in text.lines() {
        let line = raw.trim();
        if line.starts_with("/*") || line.starts_with('*') || line.starts_with("*/") {
            if line.starts_with("/*") {
                pending_comment = Some(
                    line.trim_start_matches("/*")
                        .trim_end_matches("*/")
                        .trim()
                        .to_string(),
                );
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("#undef ") {
            let name = rest.trim().to_string();
            if !name.is_empty() {
                out.push(TemplateEntry {
                    name,
                    kind: TemplateKind::Undef,
                    value: None,
                    description: pending_comment.take(),
                });
            }
        } else if let Some(rest) = line.strip_prefix("#define ") {
            let name_end = rest
                .find(|c: char| c.is_whitespace() || c == '(')
                .unwrap_or(rest.len());
            let name = rest[..name_end].to_string();
            let value = if name_end < rest.len() {
                Some(rest[name_end..].trim().to_string())
            } else {
                None
            };
            out.push(TemplateEntry {
                name,
                kind: TemplateKind::Define,
                value,
                description: pending_comment.take(),
            });
        }
    }
    out
}

/// Generate config.h.in entries from collected AC_DEFINE symbols
/// (autoheader-style): one `#undef` per symbol.
pub fn template_from_defines(defines: &[Define]) -> Vec<TemplateEntry> {
    defines
        .iter()
        .map(|d| TemplateEntry {
            name: d.name.clone(),
            kind: TemplateKind::Undef,
            value: None,
            description: d.description.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const CONFIGURE_AC: &str = "\
dnl Process this file with autoconf to produce a configure script.
AC_PREREQ([2.69])
AC_INIT([sigmaos], [1.0], [bugs@sigmaos], [sigmaos], [https://sigmaos])
AC_CONFIG_SRCDIR([src])
AC_CONFIG_HEADERS([config.h])
AC_CONFIG_FILES([Makefile src/Makefile])

AC_ARG_ENABLE([debug],
  [AS_HELP_STRING([--enable-debug], [Enable debug output])],
  [enable_debug=$enableval], [enable_debug=no])

AC_ARG_WITH([openssl],
  [AS_HELP_STRING([--with-openssl=DIR], [OpenSSL prefix])],
  [], [with_openssl=yes])

AC_DEFINE([HAVE_SIGMAOS], [1], [SigmaOS build])
AC_DEFINE_UNQUOTED([VERSION], [\"1.0\"])
AM_CONDITIONAL([DEBUG_ENABLED], [test \"$enable_debug\" = yes])
AC_CHECK_HEADERS([stdio.h openssl/ssl.h])
AC_CHECK_FUNCS([malloc socket])
AC_CHECK_LIBS([ssl crypto], [main])
AC_SUBST([prefix])
";

    #[test]
    fn parses_init_and_files() {
        let ac = parse_configure_ac(CONFIGURE_AC);
        assert_eq!(ac.package.as_deref(), Some("sigmaos"));
        assert_eq!(ac.version.as_deref(), Some("1.0"));
        assert_eq!(ac.bug_report.as_deref(), Some("bugs@sigmaos"));
        assert_eq!(ac.tar_name.as_deref(), Some("sigmaos"));
        assert_eq!(ac.prereq.as_deref(), Some("2.69"));
        assert_eq!(ac.config_headers, vec!["config.h".to_string()]);
        assert_eq!(ac.config_files.len(), 2);
        assert!(ac.subst_vars.contains(&"prefix".to_string()));
    }

    #[test]
    fn parses_options() {
        let ac = parse_configure_ac(CONFIGURE_AC);
        assert_eq!(ac.options.len(), 2);
        let debug = &ac.options[0];
        assert_eq!(debug.kind, OptionKind::Enable);
        assert_eq!(debug.name, "debug");
        assert_eq!(debug.default, Some(DefaultAction::No));
        assert!(debug.help.contains("Enable debug output"));
        let ssl = &ac.options[1];
        assert_eq!(ssl.kind, OptionKind::With);
        assert_eq!(ssl.name, "openssl");
        assert_eq!(ssl.default, Some(DefaultAction::Yes));
    }

    #[test]
    fn collects_defines_checks_conditionals() {
        let ac = parse_configure_ac(CONFIGURE_AC);
        assert_eq!(ac.defines.len(), 2);
        assert_eq!(ac.defines[0].name, "HAVE_SIGMAOS");
        assert_eq!(ac.defines[0].value.as_deref(), Some("1"));
        assert_eq!(ac.defines[0].description.as_deref(), Some("SigmaOS build"));
        assert!(ac.defines[0].quoted);
        assert!(!ac.defines[1].quoted);
        assert!(ac.defines[1].name.contains("VERSION"));
        assert_eq!(ac.conditionals, vec!["DEBUG_ENABLED".to_string()]);
        assert_eq!(ac.checks.len(), 2 + 2 + 2); // headers+funcs+libs
        assert!(ac
            .checks
            .iter()
            .any(|c| c.kind == CheckKind::Header && c.target == "openssl/ssl.h"));
        assert!(ac.checks.iter().any(|c| c.kind == CheckKind::Lib));
    }

    #[test]
    fn split_args_nested() {
        let args = split_args("[foo], [bar [baz] quux], [a,b]");
        assert_eq!(args.len(), 3);
        assert_eq!(args[1], "[bar [baz] quux]");
    }

    #[test]
    fn parses_m4_macros() {
        let m4 = "\
m4_define([AX_SIGMAOS], [
AC_DEFUN([AX_SIGMAOS_INIT], [
  AC_CHECK_HEADERS([sigmaos.h])
])
])
m4_define([MYMACRO], [body text])
";
        let macros = parse_m4(m4);
        assert!(macros.contains_key("AX_SIGMAOS"));
        assert!(macros.contains_key("AX_SIGMAOS_INIT"));
        assert!(macros.contains_key("MYMACRO"));
        assert!(macros["MYMACRO"].contains("body text"));
    }

    #[test]
    fn config_h_in_template() {
        let text = "\
/* Define to 1 if you have openssl. */
#undef HAVE_OPENSSL
#define PACKAGE_VERSION \"1.0\"
#undef HAVE_MALLOC
";
        let entries = parse_config_h_in(text);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].name, "HAVE_OPENSSL");
        assert_eq!(
            entries[0].description.as_deref(),
            Some("Define to 1 if you have openssl.")
        );
        assert_eq!(entries[1].kind, TemplateKind::Define);
        assert_eq!(entries[2].kind, TemplateKind::Undef);
        // template_from_defines
        let ac = parse_configure_ac("AC_DEFINE([FOO], [1], [desc])\n");
        let t = template_from_defines(&ac.defines);
        assert_eq!(t[0].name, "FOO");
        assert_eq!(t[0].kind, TemplateKind::Undef);
    }
}
