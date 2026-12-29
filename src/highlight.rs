//! Fast pure-Rust syntax highlighter with Adwaita-dark palette.
//! Replaces GtkSourceView5 with zero external dependencies.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ColorSpan {
    pub start: usize,
    pub end: usize,
    pub color: u32,
}

const DEFAULT_FG: u32 = 0xe2e2e2;
const COMMENT_FG: u32 = 0x7c7c85;
const KEYWORD_FG: u32 = 0xf0a040;
const FUNC_FG: u32 = 0x62a0ea;
const MACRO_FG: u32 = 0x9b8be8;
const STRING_FG: u32 = 0x57c887;
const NUMBER_FG: u32 = 0xff8f6b;
const TYPE_FG: u32 = 0x78aeed;

pub fn highlight(lang: &str, text: &str) -> Vec<ColorSpan> {
    if lang.is_empty() || text.len() > 128 * 1024 {
        return Vec::new();
    }
    let norm = match lang {
        "sh" | "shell" | "zsh" | "console" | "bash" => "bash",
        "py" | "python3" | "python" => "python",
        "js" | "javascript" | "jsx" => "js",
        "ts" | "typescript" | "tsx" => "js",
        "rs" | "rust" => "rust",
        "c" | "h" | "cpp" | "c++" | "cc" | "cxx" | "hpp" => "c",
        "go" => "go",
        "json" => "json",
        "yml" | "yaml" => "yaml",
        "toml" => "toml",
        "md" | "markdown" => "markdown",
        "sql" => "sql",
        _ => return Vec::new(),
    };

    let bytes = text.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut i = 0;
    let mut prev_was_def = false;

    let hash_comment = matches!(norm, "python" | "bash" | "yaml" | "toml");
    let slash_comment = matches!(norm, "rust" | "js" | "c" | "go");
    let dash_comment = norm == "sql";

    while i < len {
        let b = bytes[i];

        // Line comments
        if (hash_comment && b == b'#')
            || (slash_comment && b == b'/' && i + 1 < len && bytes[i + 1] == b'/')
            || (dash_comment && b == b'-' && i + 1 < len && bytes[i + 1] == b'-')
        {
            let start = i;
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            out.push(ColorSpan { start, end: i, color: COMMENT_FG });
            prev_was_def = false;
            continue;
        }

        // Block comments /* ... */
        if slash_comment && b == b'/' && i + 1 < len && bytes[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < len && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(len);
            out.push(ColorSpan { start, end: i, color: COMMENT_FG });
            prev_was_def = false;
            continue;
        }

        // Strings "..." or '...' (avoid Rust lifetimes like 'a)
        if b == b'"' || (b == b'\'' && norm != "rust") {
            let quote = b;
            let start = i;
            i += 1;
            while i < len {
                if bytes[i] == b'\\' && i + 1 < len {
                    i += 2;
                    continue;
                }
                if bytes[i] == quote {
                    i += 1;
                    break;
                }
                if bytes[i] == b'\n' && norm != "python" {
                    break;
                }
                i += 1;
            }
            out.push(ColorSpan { start, end: i, color: STRING_FG });
            prev_was_def = false;
            continue;
        }

        // Numbers
        if b.is_ascii_digit()
            && (i == 0 || !is_ident_char(bytes[i - 1]))
        {
            let start = i;
            while i < len
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'.' || bytes[i] == b'_')
            {
                i += 1;
            }
            out.push(ColorSpan { start, end: i, color: NUMBER_FG });
            prev_was_def = false;
            continue;
        }

        // Identifiers / keywords / macros / function names
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = i;
            while i < len && is_ident_char(bytes[i]) {
                i += 1;
            }
            let word = &text[start..i];
            // Python f-string prefix
            if norm == "python"
                && matches!(word, "f" | "r" | "b" | "rb" | "fr" | "rf")
                && i < len
                && (bytes[i] == b'"' || bytes[i] == b'\'')
            {
                continue;
            }
            // Rust macro invocation word!
            if norm == "rust" && i < len && bytes[i] == b'!' {
                i += 1;
                out.push(ColorSpan { start, end: i, color: MACRO_FG });
                prev_was_def = false;
                continue;
            }

            if prev_was_def {
                out.push(ColorSpan { start, end: i, color: FUNC_FG });
                prev_was_def = false;
                continue;
            }

            if is_keyword(norm, word) {
                out.push(ColorSpan { start, end: i, color: KEYWORD_FG });
                prev_was_def = matches!(word, "def" | "class" | "function");
            } else if is_builtin(norm, word) {
                out.push(ColorSpan { start, end: i, color: KEYWORD_FG });
                prev_was_def = false;
            } else if matches!(word, "true" | "false" | "True" | "False" | "None" | "null" | "nil") {
                out.push(ColorSpan { start, end: i, color: NUMBER_FG });
                prev_was_def = false;
            } else if norm == "rust"
                && (matches!(
                    word,
                    "i8" | "i16" | "i32" | "i64" | "i128" | "isize"
                        | "u8" | "u16" | "u32" | "u64" | "u128" | "usize"
                        | "f32" | "f64" | "bool" | "char" | "str" | "String" | "Vec" | "Option" | "Result" | "Self"
                ))
            {
                out.push(ColorSpan { start, end: i, color: TYPE_FG });
                prev_was_def = false;
            } else {
                prev_was_def = false;
            }
            continue;
        }

        if !b.is_ascii_whitespace() {
            prev_was_def = false;
        }
        i += 1;
    }

    out
}

#[inline]
fn is_ident_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn is_keyword(lang: &str, w: &str) -> bool {
    match lang {
        "python" => matches!(
            w,
            "def" | "return" | "if" | "elif" | "else" | "for" | "while" | "in" | "not"
                | "and" | "or" | "import" | "from" | "as" | "class" | "pass" | "break"
                | "continue" | "try" | "except" | "finally" | "with" | "yield" | "lambda"
                | "async" | "await" | "raise" | "del" | "global" | "nonlocal" | "assert"
                | "match" | "case" | "is"
        ),
        "rust" => matches!(
            w,
            "fn" | "let" | "mut" | "pub" | "struct" | "enum" | "impl" | "trait" | "for"
                | "in" | "if" | "else" | "match" | "while" | "loop" | "break" | "continue"
                | "return" | "use" | "mod" | "crate" | "super" | "self" | "const" | "static"
                | "type" | "where" | "as" | "async" | "await" | "move" | "ref" | "unsafe"
                | "extern" | "dyn"
        ),
        "js" => matches!(
            w,
            "function" | "const" | "let" | "var" | "return" | "if" | "else" | "for" | "while"
                | "do" | "switch" | "case" | "break" | "continue" | "class" | "extends"
                | "new" | "this" | "import" | "export" | "from" | "default" | "async"
                | "await" | "try" | "catch" | "finally" | "throw" | "typeof" | "instanceof"
                | "interface" | "type" | "enum" | "implements" | "private" | "public"
        ),
        "c" => matches!(
            w,
            "int" | "char" | "void" | "float" | "double" | "long" | "short" | "unsigned"
                | "signed" | "const" | "static" | "extern" | "struct" | "enum" | "union"
                | "typedef" | "if" | "else" | "for" | "while" | "do" | "switch" | "case"
                | "default" | "break" | "continue" | "return" | "sizeof" | "class"
                | "namespace" | "template" | "typename" | "public" | "private" | "protected"
                | "virtual" | "override" | "auto" | "nullptr" | "using" | "include"
        ),
        "go" => matches!(
            w,
            "func" | "package" | "import" | "var" | "const" | "type" | "struct" | "interface"
                | "map" | "chan" | "if" | "else" | "for" | "range" | "switch" | "case"
                | "default" | "break" | "continue" | "return" | "go" | "defer" | "select"
        ),
        "bash" => matches!(
            w,
            "if" | "then" | "else" | "elif" | "fi" | "for" | "in" | "do" | "done" | "while"
                | "case" | "esac" | "function" | "local" | "export" | "return" | "exit"
                | "echo" | "cd" | "rm" | "cp" | "mv" | "mkdir" | "ls" | "cat" | "grep" | "cargo"
        ),
        "sql" => matches!(
            w,
            "SELECT" | "FROM" | "WHERE" | "INSERT" | "INTO" | "VALUES" | "UPDATE" | "SET"
                | "DELETE" | "CREATE" | "TABLE" | "DROP" | "JOIN" | "LEFT" | "RIGHT" | "INNER"
                | "ON" | "GROUP" | "BY" | "ORDER" | "LIMIT" | "AS" | "AND" | "OR" | "NOT"
                | "select" | "from" | "where" | "insert" | "update" | "delete" | "create"
        ),
        _ => false,
    }
}

fn is_builtin(lang: &str, w: &str) -> bool {
    match lang {
        "python" => matches!(
            w,
            "print" | "len" | "range" | "str" | "int" | "float" | "list" | "dict" | "set"
                | "tuple" | "bool" | "open" | "enumerate" | "zip" | "map" | "filter" | "sum"
                | "min" | "max" | "sorted" | "abs" | "type" | "isinstance"
        ),
        _ => false,
    }
}

pub fn color_at(spans: &[ColorSpan], byte_pos: usize) -> u32 {
    let idx = spans.partition_point(|s| s.end <= byte_pos);
    if let Some(s) = spans.get(idx) {
        if byte_pos >= s.start && byte_pos < s.end {
            return s.color;
        }
    }
    DEFAULT_FG
}
