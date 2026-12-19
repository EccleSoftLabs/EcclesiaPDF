//! Recursive-descent LaTeX math parser producing a structured [`MathNode`] AST.
//!
//! Designed to be total and panic-free on arbitrary or malformed input, with bounded
//! recursion depth so pathological nesting cannot overflow the stack.

use super::symbols::{
    AtomKind, is_big_op, is_limits_text_operator, is_text_operator, lookup_symbol,
};

/// Maximum nesting depth permitted during recursive parsing.
const MAX_DEPTH: usize = 64;

/// TeX math typesetting style controlling glyph sizing and script placement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MathStyle {
    /// Display math (`$$...$$`, `\displaystyle`).
    Display,
    /// Inline text math (`$...$`, `\textstyle`).
    Text,
    /// First-level script size (`\scriptstyle`).
    Script,
    /// Second-level script size (`\scriptscriptstyle`).
    ScriptScript,
}

/// Math font family / weight override applied by styling macros.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FontVariant {
    /// Default math style (Latin letters italic, digits and operators upright).
    Normal,
    /// Upright serif (`\mathrm`, `\text`, `\textrm`).
    Roman,
    /// Upright bold (`\mathbf`, `\textbf`).
    Bold,
    /// Math italic (`\mathit`, `\textit`).
    Italic,
    /// Bold italic (`\boldsymbol`, `\bm`).
    BoldItalic,
    /// Sans-serif (`\mathsf`, `\textsf`).
    Sans,
    /// Monospace (`\mathtt`, `\texttt`).
    Mono,
    /// Blackboard bold / double-struck (`\mathbb`).
    Blackboard,
    /// Calligraphic / script (`\mathcal`, `\mathscr`).
    Calligraphic,
    /// Fraktur (`\mathfrak`).
    Fraktur,
}

/// Accent or over/under decoration applied to a math expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AccentKind {
    /// Circumflex (`\hat`).
    Hat,
    /// Wide circumflex (`\widehat`).
    WideHat,
    /// Tilde (`\tilde`).
    Tilde,
    /// Wide tilde (`\widetilde`).
    WideTilde,
    /// Short macron bar (`\bar`).
    Bar,
    /// Full-width overline (`\overline`).
    Overline,
    /// Full-width underline (`\underline`).
    Underline,
    /// Vector arrow (`\vec`).
    Vec,
    /// Full-width right arrow above (`\overrightarrow`).
    OverRightArrow,
    /// Full-width left arrow above (`\overleftarrow`).
    OverLeftArrow,
    /// Single dot (`\dot`).
    Dot,
    /// Double dot (`\ddot`).
    DDot,
    /// Triple dot (`\dddot`).
    DDDot,
    /// Acute accent (`\acute`).
    Acute,
    /// Grave accent (`\grave`).
    Grave,
    /// Breve accent (`\breve`).
    Breve,
    /// Caron / check (`\check`).
    Check,
    /// Horizontal brace above (`\overbrace`).
    Overbrace,
    /// Horizontal brace below (`\underbrace`).
    Underbrace,
    /// Diagonal strike-through (`\cancel`).
    Cancel,
}

/// Extensible delimiter kind for `\left`/`\right` and sized delimiter macros.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DelimKind {
    /// Invisible null delimiter (`.`).
    None,
    /// Left parenthesis `(`.
    ParenLeft,
    /// Right parenthesis `)`.
    ParenRight,
    /// Left square bracket `[`.
    BracketLeft,
    /// Right square bracket `]`.
    BracketRight,
    /// Left curly brace `\{`.
    BraceLeft,
    /// Right curly brace `\}`.
    BraceRight,
    /// Single vertical bar `|`.
    Vert,
    /// Double vertical bar `\|`.
    DoubleVert,
    /// Left angle bracket `\langle`.
    AngleLeft,
    /// Right angle bracket `\rangle`.
    AngleRight,
    /// Left floor `\lfloor`.
    FloorLeft,
    /// Right floor `\rfloor`.
    FloorRight,
    /// Left ceiling `\lceil`.
    CeilLeft,
    /// Right ceiling `\rceil`.
    CeilRight,
    /// Forward slash `/`.
    Slash,
    /// Backslash `\backslash`.
    Backslash,
}

/// Matrix or multi-line alignment environment kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum MatrixKind {
    /// Undelimited matrix or array (`matrix`, `smallmatrix`, `array`).
    Plain,
    /// Parenthesized matrix (`pmatrix`).
    Paren,
    /// Square-bracketed matrix (`bmatrix`).
    Bracket,
    /// Curly-braced matrix (`Bmatrix`).
    Brace,
    /// Single-bar determinant matrix (`vmatrix`).
    Vert,
    /// Double-bar norm matrix (`Vmatrix`).
    DoubleVert,
    /// Left-brace piecewise cases (`cases`, `dcases`).
    Cases,
    /// Multi-line aligned equations (`align`, `align*`, `aligned`, `eqnarray`, `split`).
    Aligned,
    /// Multi-line centered equations (`gather`, `gather*`, `gathered`, `multline`).
    Gathered,
}

/// Abstract syntax tree node representing a parsed LaTeX math expression.
#[derive(Debug, Clone)]
pub(crate) enum MathNode {
    /// Horizontal sequence of math nodes.
    Row(Vec<MathNode>),
    /// Single symbol, variable, digit, operator, or punctuation atom.
    Symbol {
        /// Rendered Unicode text for the atom.
        text: String,
        /// TeX spacing classification.
        kind: AtomKind,
        /// Italicized flag.
        italic: bool,
        /// Bold flag.
        bold: bool,
        /// Monospace flag.
        mono: bool,
        /// Sans-serif flag.
        sans: bool,
    },
    /// Literal upright text run (`\text{...}`, `\mbox{...}`, etc.).
    Text(String),
    /// Explicit horizontal spacing in `em` units (may be negative for `\!`).
    Space(f32),
    /// Fraction or stacked binomial (`\frac`, `\dfrac`, `\tfrac`, `\over`, `\atop`).
    Frac {
        /// Numerator expression.
        num: Box<MathNode>,
        /// Denominator expression.
        den: Box<MathNode>,
        /// Whether to draw the horizontal fraction rule (`false` for `\binom` / `\atop`).
        bar: bool,
        /// Forced math style (`Some(Display)` for `\dfrac`, `Some(Text)` for `\tfrac`).
        force_style: Option<MathStyle>,
    },
    /// Square or nth root (`\sqrt`, `\sqrt[n]{x}`).
    Sqrt {
        /// Optional root degree index.
        index: Option<Box<MathNode>>,
        /// Expression inside the radical.
        radicand: Box<MathNode>,
    },
    /// Base expression with subscript and/or superscript attachments.
    Scripts {
        /// Base expression receiving scripts.
        base: Box<MathNode>,
        /// Optional subscript expression.
        sub: Option<Box<MathNode>>,
        /// Optional superscript expression.
        sup: Option<Box<MathNode>>,
        /// Explicit limits override (`Some(true)` = above/below, `Some(false)` = side, `None` = auto).
        limits: Option<bool>,
    },
    /// Large math operator (`\sum`, `\int`, ...) or named text operator (`\sin`, `\lim`, ...).
    BigOp {
        /// Rendered glyph or operator text.
        glyph: String,
        /// `true` for upright text operators (`\sin`, `\lim`, `\operatorname`), `false` for symbol ops.
        is_text_op: bool,
        /// Whether limits default to above/below in display style.
        default_limits: bool,
    },
    /// Expression enclosed in extensible or explicitly sized delimiters.
    Delimited {
        /// Left delimiter.
        left: DelimKind,
        /// Right delimiter.
        right: DelimKind,
        /// Inner expression.
        body: Box<MathNode>,
        /// Minimum scale factor (`1.0` for `\left`/`\right`, `>1.0` for `\big`..`\Bigg`).
        min_scale: f32,
    },
    /// Accent or line/brace decoration applied to an expression.
    Accent {
        /// Accent kind.
        kind: AccentKind,
        /// Decorated expression.
        body: Box<MathNode>,
    },
    /// Expression with stacked annotation above and/or below (`\overset`, `\underset`, `\overbrace^`).
    OverUnder {
        /// Base expression.
        base: Box<MathNode>,
        /// Optional annotation above.
        over: Option<Box<MathNode>>,
        /// Optional annotation below.
        under: Option<Box<MathNode>>,
    },
    /// Matrix, cases, array, or multi-line aligned/gathered environment.
    Matrix {
        /// Environment presentation kind.
        kind: MatrixKind,
        /// Grid of cells (`rows[r][c]`).
        rows: Vec<Vec<MathNode>>,
        /// Column alignments (`'l'`, `'c'`, or `'r'`).
        col_aligns: Vec<char>,
    },
    /// Font-styled subtree (`\mathbf`, `\mathbb`, `\mathcal`, `\mathfrak`, ...).
    Styled {
        /// Font variant to apply.
        variant: FontVariant,
        /// Styled subtree.
        body: Box<MathNode>,
    },
    /// Foreground color override (`\color`, `\textcolor`).
    Color {
        /// CSS or LaTeX color name / hex string.
        color: String,
        /// Colored subtree.
        body: Box<MathNode>,
    },
    /// Framed box around an expression (`\boxed`).
    Boxed(Box<MathNode>),
    /// Invisible spacer matching the dimensions of `body` (`\phantom`, `\hphantom`).
    Phantom {
        /// Measured but invisible subtree.
        body: Box<MathNode>,
        /// `true` for `\hphantom` (preserves width only, zero height/depth).
        zero_height: bool,
    },
    /// Inline TeX math style switch (`\displaystyle`, `\textstyle`, `\scriptstyle`, `\scriptscriptstyle`).
    StyleSwitch(MathStyle),
    /// Equation tag (`\tag{1}` -> `"(1)"`, `\tag*{1}` -> `"1"`).
    Tag(String),
}

/// Parses a LaTeX math string into a [`MathNode`] AST.
///
/// Never panics on malformed or deeply nested input; unclosed groups, missing arguments,
/// or unknown commands degrade gracefully into readable content.
pub(crate) fn parse_latex(input: &str) -> MathNode {
    let mut parser = Parser {
        src: input,
        pos: 0,
        depth: 0,
    };
    parser.parse_seq(StopMode::Eof)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StopMode {
    Eof,
    Brace,
    Right,
    EnvCell,
    EnvEnd,
    Bracket,
    Substack,
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    depth: usize,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.src[self.pos..]
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn next_char(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn skip_ws(&mut self) {
        loop {
            let mut progressed = false;
            while let Some(ch) = self.peek() {
                if ch.is_ascii_whitespace() {
                    self.pos += ch.len_utf8();
                    progressed = true;
                } else {
                    break;
                }
            }
            // Skip LaTeX `%` line comments (escaped `\%` is handled as a command).
            if self.peek() == Some('%') {
                while let Some(ch) = self.next_char() {
                    if ch == '\n' {
                        break;
                    }
                }
                progressed = true;
            }
            if !progressed {
                break;
            }
        }
    }

    fn skip_inline_spaces(&mut self) {
        while let Some(ch) = self.peek() {
            if ch == ' ' || ch == '\t' {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    /// Reads a LaTeX command name assuming the leading `\` has already been consumed.
    fn read_command_name(&mut self) -> &'a str {
        let start = self.pos;
        let Some(first) = self.peek() else {
            return "";
        };
        if first.is_ascii_alphabetic() {
            self.pos += 1;
            while let Some(ch) = self.peek() {
                if ch.is_ascii_alphabetic() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        } else {
            self.pos += first.len_utf8();
        }
        &self.src[start..self.pos]
    }

    /// Peeks the next command name (skipping whitespace) without advancing `self.pos`.
    fn peek_command(&self) -> Option<&'a str> {
        let mut p = Parser {
            src: self.src,
            pos: self.pos,
            depth: self.depth,
        };
        p.skip_ws();
        if p.peek() == Some('\\') {
            p.pos += 1;
            Some(p.read_command_name())
        } else {
            None
        }
    }

    /// Consumes a leading `\` and returns its command name (skipping leading whitespace).
    fn consume_command(&mut self) -> &'a str {
        self.skip_ws();
        if self.peek() == Some('\\') {
            self.pos += 1;
            self.read_command_name()
        } else {
            ""
        }
    }

    fn parse_group_seq(&mut self, stop: StopMode) -> MathNode {
        if self.depth >= MAX_DEPTH {
            return MathNode::Row(Vec::new());
        }
        self.depth += 1;
        let node = self.parse_seq(stop);
        self.depth -= 1;
        node
    }

    fn should_stop(&self, stop: StopMode) -> bool {
        let mut probe = Parser {
            src: self.src,
            pos: self.pos,
            depth: self.depth,
        };
        probe.skip_ws();
        let Some(ch) = probe.peek() else {
            return true;
        };
        match stop {
            StopMode::Eof => false,
            StopMode::Brace => ch == '}',
            StopMode::Bracket => ch == ']',
            StopMode::Right => {
                if ch == '}' || ch == '&' {
                    return true;
                }
                if ch == '\\' {
                    probe.pos += 1;
                    let cmd = probe.read_command_name();
                    return matches!(cmd, "right" | "\\" | "cr" | "end");
                }
                false
            }
            StopMode::EnvCell => {
                if ch == '&' {
                    return true;
                }
                if ch == '\\' {
                    probe.pos += 1;
                    let cmd = probe.read_command_name();
                    return matches!(cmd, "\\" | "cr" | "end");
                }
                false
            }
            StopMode::EnvEnd => {
                if ch == '\\' {
                    probe.pos += 1;
                    return probe.read_command_name() == "end";
                }
                false
            }
            StopMode::Substack => {
                if ch == '}' {
                    return true;
                }
                if ch == '\\' {
                    probe.pos += 1;
                    return matches!(probe.read_command_name(), "\\" | "cr");
                }
                false
            }
        }
    }

    fn parse_seq(&mut self, stop: StopMode) -> MathNode {
        let mut items: Vec<MathNode> = Vec::new();
        loop {
            self.skip_ws();
            if self.should_stop(stop) {
                break;
            }
            let prev_pos = self.pos;

            // Check group-scoped infix and switch commands before parsing a regular atom.
            if let Some(cmd) = self.peek_command() {
                match cmd {
                    "over" | "atop" | "choose" => {
                        self.consume_command();
                        let num = wrap_row(items);
                        let den = self.parse_group_seq(stop);
                        return match cmd {
                            "over" => MathNode::Frac {
                                num: Box::new(num),
                                den: Box::new(den),
                                bar: true,
                                force_style: None,
                            },
                            "atop" => MathNode::Frac {
                                num: Box::new(num),
                                den: Box::new(den),
                                bar: false,
                                force_style: None,
                            },
                            _ => MathNode::Delimited {
                                left: DelimKind::ParenLeft,
                                right: DelimKind::ParenRight,
                                body: Box::new(MathNode::Frac {
                                    num: Box::new(num),
                                    den: Box::new(den),
                                    bar: false,
                                    force_style: None,
                                }),
                                min_scale: 1.0,
                            },
                        };
                    }
                    "color" => {
                        self.consume_command();
                        let color = self.parse_raw_group();
                        let body = self.parse_group_seq(stop);
                        items.push(MathNode::Color {
                            color,
                            body: Box::new(body),
                        });
                        break;
                    }
                    "rm" | "bf" | "it" | "sf" | "tt" => {
                        self.consume_command();
                        let variant = match cmd {
                            "rm" => FontVariant::Roman,
                            "bf" => FontVariant::Bold,
                            "it" => FontVariant::Italic,
                            "sf" => FontVariant::Sans,
                            _ => FontVariant::Mono,
                        };
                        let body = self.parse_group_seq(stop);
                        items.push(MathNode::Styled {
                            variant,
                            body: Box::new(body),
                        });
                        break;
                    }
                    _ => {}
                }
            }

            if let Some(node) = self.parse_atom_with_scripts() {
                items.push(node);
            }

            // Guarantee strict forward progress on any unexpected token.
            if self.pos == prev_pos && self.next_char().is_none() {
                break;
            }
        }
        wrap_row(items)
    }

    fn parse_atom_with_scripts(&mut self) -> Option<MathNode> {
        self.skip_ws();
        let base = match self.peek()? {
            '^' | '_' => MathNode::Row(Vec::new()),
            _ => self.parse_atom()?,
        };

        let mut sub: Option<MathNode> = None;
        let mut sup: Option<MathNode> = None;
        let mut limits: Option<bool> = None;
        let mut primes: usize = 0;

        loop {
            self.skip_ws();
            match self.peek() {
                Some('\'') => {
                    self.pos += 1;
                    primes += 1;
                    continue;
                }
                Some('_') => {
                    self.pos += 1;
                    let arg = self.parse_arg();
                    sub = Some(match sub.take() {
                        Some(prev) => combine_nodes(prev, arg),
                        None => arg,
                    });
                    continue;
                }
                Some('^') => {
                    self.pos += 1;
                    let arg = self.parse_arg();
                    sup = Some(match sup.take() {
                        Some(prev) => combine_nodes(prev, arg),
                        None => arg,
                    });
                    continue;
                }
                _ => {}
            }

            if let Some(cmd) = self.peek_command() {
                if cmd == "limits" {
                    self.consume_command();
                    limits = Some(true);
                    continue;
                }
                if cmd == "nolimits" {
                    self.consume_command();
                    limits = Some(false);
                    continue;
                }
            }
            break;
        }

        if primes > 0 {
            let prime_text = match primes {
                1 => "′".to_string(),
                2 => "″".to_string(),
                3 => "‴".to_string(),
                4 => "⁗".to_string(),
                n => "′".repeat(n),
            };
            let prime_node = plain_sym(prime_text, AtomKind::Ord, false);
            sup = Some(match sup.take() {
                Some(existing) => combine_nodes(prime_node, existing),
                None => prime_node,
            });
        }

        if sub.is_none() && sup.is_none() {
            return Some(base);
        }

        // Attach scripts on `\overbrace` / `\underbrace` as OverUnder annotations.
        if matches!(
            base,
            MathNode::Accent {
                kind: AccentKind::Overbrace | AccentKind::Underbrace,
                ..
            }
        ) {
            return Some(MathNode::OverUnder {
                base: Box::new(base),
                over: sup.map(Box::new),
                under: sub.map(Box::new),
            });
        }

        Some(MathNode::Scripts {
            base: Box::new(base),
            sub: sub.map(Box::new),
            sup: sup.map(Box::new),
            limits,
        })
    }

    fn parse_atom(&mut self) -> Option<MathNode> {
        self.skip_ws();
        let ch = self.peek()?;
        match ch {
            '{' => {
                self.pos += 1;
                let node = self.parse_group_seq(StopMode::Brace);
                self.skip_ws();
                if self.peek() == Some('}') {
                    self.pos += 1;
                }
                Some(node)
            }
            '}' => {
                // Stray unmatched closing brace: consume and skip gracefully.
                self.pos += 1;
                None
            }
            '\\' => {
                self.pos += 1;
                let cmd = self.read_command_name();
                self.parse_command(cmd)
            }
            '~' => {
                self.pos += 1;
                Some(MathNode::Space(0.25))
            }
            _ => {
                self.pos += ch.len_utf8();
                Some(char_to_symbol(ch))
            }
        }
    }

    /// Parses a single required TeX argument (`{...}` or a single atom).
    fn parse_arg(&mut self) -> MathNode {
        self.skip_ws();
        if self.depth >= MAX_DEPTH {
            // Still consume a `{...}` or single char? No, avoid unbounded recursion; return empty.
            return MathNode::Row(Vec::new());
        }
        let Some(ch) = self.peek() else {
            return MathNode::Row(Vec::new());
        };
        if ch == '}' || ch == '&' {
            return MathNode::Row(Vec::new());
        }
        if let Some(cmd) = self.peek_command()
            && matches!(cmd, "right" | "end" | "\\" | "cr")
        {
            return MathNode::Row(Vec::new());
        }
        if ch == '{' {
            self.pos += 1;
            let node = self.parse_group_seq(StopMode::Brace);
            self.skip_ws();
            if self.peek() == Some('}') {
                self.pos += 1;
            }
            return node;
        }
        self.depth += 1;
        let node = self
            .parse_atom()
            .unwrap_or_else(|| MathNode::Row(Vec::new()));
        self.depth -= 1;
        node
    }

    /// Parses an optional `[...]` argument if present.
    fn parse_opt_arg(&mut self) -> Option<MathNode> {
        self.skip_ws();
        if self.peek() != Some('[') {
            return None;
        }
        self.pos += 1;
        let node = self.parse_group_seq(StopMode::Bracket);
        self.skip_ws();
        if self.peek() == Some(']') {
            self.pos += 1;
        }
        Some(node)
    }

    /// Reads a raw `{...}` string argument verbatim (for environment names, colors, labels, specs).
    fn parse_raw_group(&mut self) -> String {
        self.skip_ws();
        if self.peek() != Some('{') {
            return self.next_char().map(|c| c.to_string()).unwrap_or_default();
        }
        self.pos += 1;
        let mut depth = 1usize;
        let mut out = String::new();
        while let Some(ch) = self.next_char() {
            match ch {
                '{' => {
                    depth += 1;
                    out.push(ch);
                }
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                    out.push(ch);
                }
                _ => out.push(ch),
            }
        }
        out
    }

    /// Reads a text-mode `{...}` argument while preserving spaces and interpreting basic escapes.
    fn parse_text_arg(&mut self) -> String {
        self.skip_ws();
        if self.peek() != Some('{') {
            return self.next_char().map(|c| c.to_string()).unwrap_or_default();
        }
        self.pos += 1;
        let mut depth = 1usize;
        let mut out = String::new();
        while let Some(ch) = self.next_char() {
            match ch {
                '{' => depth += 1,
                '}' => {
                    depth -= 1;
                    if depth == 0 {
                        break;
                    }
                }
                '\\' => {
                    let cmd = self.read_command_name();
                    match cmd {
                        "%" => out.push('%'),
                        "&" => out.push('&'),
                        "$" => out.push('$'),
                        "#" => out.push('#'),
                        "_" => out.push('_'),
                        "{" => out.push('{'),
                        "}" => out.push('}'),
                        " " | "," | ":" | ";" => out.push(' '),
                        "quad" => out.push_str("  "),
                        "qquad" => out.push_str("    "),
                        "textbackslash" => out.push('\\'),
                        "textless" => out.push('<'),
                        "textgreater" => out.push('>'),
                        "textbar" => out.push('|'),
                        "ldots" | "dots" => out.push('…'),
                        "" => {}
                        other => {
                            if let Some(info) = lookup_symbol(other) {
                                out.push_str(info.glyph);
                            }
                        }
                    }
                }
                '~' => out.push('\u{00A0}'),
                '\r' => {}
                '\n' => out.push(' '),
                other => out.push(other),
            }
        }
        out
    }

    fn parse_command(&mut self, cmd: &'a str) -> Option<MathNode> {
        if cmd.is_empty() {
            return None;
        }

        // 1. Fractions & binomials
        match cmd {
            "frac" | "dfrac" | "tfrac" | "cfrac" => {
                if cmd == "cfrac" {
                    // Optional `[l]` / `[r]` / `[c]` alignment argument on `\cfrac`.
                    let _ = self.parse_opt_arg();
                }
                let force_style = match cmd {
                    "dfrac" | "cfrac" => Some(MathStyle::Display),
                    "tfrac" => Some(MathStyle::Text),
                    _ => None,
                };
                let num = self.parse_arg();
                let den = self.parse_arg();
                return Some(MathNode::Frac {
                    num: Box::new(num),
                    den: Box::new(den),
                    bar: true,
                    force_style,
                });
            }
            "binom" | "dbinom" | "tbinom" => {
                let force_style = match cmd {
                    "dbinom" => Some(MathStyle::Display),
                    "tbinom" => Some(MathStyle::Text),
                    _ => None,
                };
                let num = self.parse_arg();
                let den = self.parse_arg();
                return Some(MathNode::Delimited {
                    left: DelimKind::ParenLeft,
                    right: DelimKind::ParenRight,
                    body: Box::new(MathNode::Frac {
                        num: Box::new(num),
                        den: Box::new(den),
                        bar: false,
                        force_style,
                    }),
                    min_scale: 1.0,
                });
            }
            "sqrt" => {
                let index = self.parse_opt_arg();
                let radicand = self.parse_arg();
                return Some(MathNode::Sqrt {
                    index: index.map(Box::new),
                    radicand: Box::new(radicand),
                });
            }
            _ => {}
        }

        // 2. Delimiters (\left/\right/\middle and \big..\Bigg)
        match cmd {
            "left" => {
                let left = self.parse_delim();
                let body = self.parse_group_seq(StopMode::Right);
                let right = if self.peek_command() == Some("right") {
                    self.consume_command();
                    self.parse_delim()
                } else {
                    DelimKind::None
                };
                return Some(MathNode::Delimited {
                    left,
                    right,
                    body: Box::new(body),
                    min_scale: 1.0,
                });
            }
            "right" => {
                // Stray `\right` without matching `\left`: recover by emitting its delimiter.
                let delim = self.parse_delim();
                return delim_to_symbol(delim);
            }
            "middle" => {
                let delim = self.parse_delim();
                return delim_to_symbol(delim);
            }
            "big" | "bigl" | "bigr" | "bigm" | "Big" | "Bigl" | "Bigr" | "Bigm" | "bigg"
            | "biggl" | "biggr" | "biggm" | "Bigg" | "Biggl" | "Biggr" | "Biggm" => {
                let scale = if cmd.starts_with("Bigg") {
                    2.3
                } else if cmd.starts_with("bigg") {
                    1.9
                } else if cmd.starts_with("Big") {
                    1.5
                } else {
                    1.2
                };
                let delim = self.parse_delim();
                let is_right =
                    cmd.ends_with('r') || (!cmd.ends_with('l') && is_closing_delim(delim));
                let (left, right) = if is_right {
                    (DelimKind::None, delim)
                } else {
                    (delim, DelimKind::None)
                };
                return Some(MathNode::Delimited {
                    left,
                    right,
                    body: Box::new(MathNode::Row(Vec::new())),
                    min_scale: scale,
                });
            }
            _ => {}
        }

        // 3. Environments
        if cmd == "begin" {
            return Some(self.parse_env());
        }
        if cmd == "end" {
            // Stray unmatched `\end{...}`: consume its argument and recover.
            let _ = self.parse_raw_group();
            return None;
        }
        if cmd == "substack" {
            return Some(self.parse_substack());
        }

        // 4. Text & font styling macros
        match cmd {
            "text" | "textrm" | "mbox" | "hbox" | "textnormal" | "textup" | "textmd" | "textsc" => {
                return Some(MathNode::Text(self.parse_text_arg()));
            }
            "textbf" => {
                let text = self.parse_text_arg();
                return Some(MathNode::Styled {
                    variant: FontVariant::Bold,
                    body: Box::new(MathNode::Text(text)),
                });
            }
            "textit" | "emph" => {
                let text = self.parse_text_arg();
                return Some(MathNode::Styled {
                    variant: FontVariant::Italic,
                    body: Box::new(MathNode::Text(text)),
                });
            }
            "texttt" => {
                let text = self.parse_text_arg();
                return Some(MathNode::Styled {
                    variant: FontVariant::Mono,
                    body: Box::new(MathNode::Text(text)),
                });
            }
            "textsf" => {
                let text = self.parse_text_arg();
                return Some(MathNode::Styled {
                    variant: FontVariant::Sans,
                    body: Box::new(MathNode::Text(text)),
                });
            }
            "operatorname" => {
                let has_star = if self.peek() == Some('*') {
                    self.pos += 1;
                    true
                } else {
                    false
                };
                let name = self.parse_text_arg();
                return Some(MathNode::BigOp {
                    glyph: name,
                    is_text_op: true,
                    default_limits: has_star,
                });
            }
            "mathrm" | "mathbf" | "mathit" | "mathsf" | "mathtt" | "mathbb" | "mathcal"
            | "mathscr" | "mathfrak" | "boldsymbol" | "bm" | "mathbfit" | "mathnormal" => {
                let variant = match cmd {
                    "mathrm" => FontVariant::Roman,
                    "mathbf" => FontVariant::Bold,
                    "mathit" => FontVariant::Italic,
                    "mathsf" => FontVariant::Sans,
                    "mathtt" => FontVariant::Mono,
                    "mathbb" => FontVariant::Blackboard,
                    "mathcal" | "mathscr" => FontVariant::Calligraphic,
                    "mathfrak" => FontVariant::Fraktur,
                    "boldsymbol" | "bm" | "mathbfit" => FontVariant::BoldItalic,
                    _ => FontVariant::Normal,
                };
                let body = self.parse_arg();
                return Some(MathNode::Styled {
                    variant,
                    body: Box::new(body),
                });
            }
            _ => {}
        }

        // 5. Accents & decorations
        if let Some(kind) = command_to_accent(cmd) {
            let body = self.parse_arg();
            return Some(MathNode::Accent {
                kind,
                body: Box::new(body),
            });
        }

        // 6. Over/Under & extensible arrows
        match cmd {
            "overset" | "stackrel" => {
                let over = self.parse_arg();
                let base = self.parse_arg();
                return Some(MathNode::OverUnder {
                    base: Box::new(base),
                    over: Some(Box::new(over)),
                    under: None,
                });
            }
            "underset" => {
                let under = self.parse_arg();
                let base = self.parse_arg();
                return Some(MathNode::OverUnder {
                    base: Box::new(base),
                    over: None,
                    under: Some(Box::new(under)),
                });
            }
            "xrightarrow" | "xleftarrow" => {
                let under = self.parse_opt_arg();
                let over = self.parse_arg();
                let arrow = if cmd == "xrightarrow" { "⟶" } else { "⟵" };
                let over_opt = if is_empty_node(&over) {
                    None
                } else {
                    Some(Box::new(over))
                };
                return Some(MathNode::OverUnder {
                    base: Box::new(plain_sym(arrow.to_string(), AtomKind::Rel, false)),
                    over: over_opt,
                    under: under.map(Box::new),
                });
            }
            _ => {}
        }

        // 7. Boxes, color, phantom, tags, style switches, spacing, modulo, negation
        match cmd {
            "boxed" => {
                let body = self.parse_arg();
                return Some(MathNode::Boxed(Box::new(body)));
            }
            "textcolor" => {
                let color = self.parse_raw_group();
                let body = self.parse_arg();
                return Some(MathNode::Color {
                    color,
                    body: Box::new(body),
                });
            }
            "phantom" | "vphantom" => {
                let body = self.parse_arg();
                return Some(MathNode::Phantom {
                    body: Box::new(body),
                    zero_height: false,
                });
            }
            "hphantom" => {
                let body = self.parse_arg();
                return Some(MathNode::Phantom {
                    body: Box::new(body),
                    zero_height: true,
                });
            }
            "tag" => {
                let starred = if self.peek() == Some('*') {
                    self.pos += 1;
                    true
                } else {
                    false
                };
                let label = self.parse_text_arg();
                let formatted = if starred { label } else { format!("({label})") };
                return Some(MathNode::Tag(formatted));
            }
            "label" | "cline" => {
                let _ = self.parse_raw_group();
                return None;
            }
            "nonumber" | "notag" | "allowbreak" | "linebreak" | "nobreak" | "strut"
            | "mathstrut" | "relax" | "protect" | "noindent" | "centering" | "hline" | "hfill"
            | "tiny" | "scriptsize" | "footnotesize" | "small" | "normalsize" | "large"
            | "Large" | "LARGE" | "huge" | "Huge" | "limits" | "nolimits" | "phantomsection" => {
                return None;
            }
            "smash" => {
                let _ = self.parse_opt_arg();
                return Some(self.parse_arg());
            }
            "mathclap" | "mathllap" | "mathrlap" | "lefteqn" => {
                return Some(self.parse_arg());
            }
            "mathord" | "mathbin" | "mathrel" | "mathop" | "mathopen" | "mathclose"
            | "mathpunct" => {
                let target_kind = match cmd {
                    "mathord" => AtomKind::Ord,
                    "mathbin" => AtomKind::Bin,
                    "mathrel" => AtomKind::Rel,
                    "mathop" => AtomKind::Op,
                    "mathopen" => AtomKind::Open,
                    "mathclose" => AtomKind::Close,
                    _ => AtomKind::Punct,
                };
                let mut arg = self.parse_arg();
                if let MathNode::Symbol { ref mut kind, .. } = arg {
                    *kind = target_kind;
                }
                return Some(arg);
            }
            "displaystyle" => return Some(MathNode::StyleSwitch(MathStyle::Display)),
            "textstyle" => return Some(MathNode::StyleSwitch(MathStyle::Text)),
            "scriptstyle" => return Some(MathNode::StyleSwitch(MathStyle::Script)),
            "scriptscriptstyle" => return Some(MathNode::StyleSwitch(MathStyle::ScriptScript)),
            "pmod" => {
                let arg = self.parse_arg();
                return Some(MathNode::Row(vec![
                    MathNode::Space(0.5),
                    MathNode::Delimited {
                        left: DelimKind::ParenLeft,
                        right: DelimKind::ParenRight,
                        body: Box::new(MathNode::Row(vec![
                            MathNode::Text("mod".to_string()),
                            MathNode::Space(0.28),
                            arg,
                        ])),
                        min_scale: 1.0,
                    },
                ]));
            }
            "pod" => {
                let arg = self.parse_arg();
                return Some(MathNode::Row(vec![
                    MathNode::Space(0.5),
                    MathNode::Delimited {
                        left: DelimKind::ParenLeft,
                        right: DelimKind::ParenRight,
                        body: Box::new(arg),
                        min_scale: 1.0,
                    },
                ]));
            }
            "not" => return Some(self.parse_not()),
            "," | "thinspace" => return Some(MathNode::Space(0.167)),
            ":" | ">" | "medspace" => return Some(MathNode::Space(0.222)),
            ";" | "thickspace" => return Some(MathNode::Space(0.278)),
            "!" | "negthinspace" => return Some(MathNode::Space(-0.167)),
            "negmedspace" => return Some(MathNode::Space(-0.222)),
            "negthickspace" => return Some(MathNode::Space(-0.278)),
            " " => return Some(MathNode::Space(0.25)),
            "enspace" => return Some(MathNode::Space(0.5)),
            "quad" => return Some(MathNode::Space(1.0)),
            "qquad" => return Some(MathNode::Space(2.0)),
            "hspace" => {
                if self.peek() == Some('*') {
                    self.pos += 1;
                }
                let raw = self.parse_raw_group();
                return Some(MathNode::Space(parse_length_em(&raw)));
            }
            "kern" | "mkern" | "mskip" | "hskip" => {
                let raw = self.parse_dimen();
                return Some(MathNode::Space(parse_length_em(&raw)));
            }
            "\\" | "cr" => {
                // Outside a matrix environment, treat `\\` as a soft line/word break space.
                if self.peek() == Some('*') {
                    self.pos += 1;
                }
                self.skip_optional_row_spacing();
                return Some(MathNode::Space(0.5));
            }
            _ => {}
        }

        // 8. Big operators (\sum, \prod, \int, ...)
        if let Some((glyph, default_limits)) = is_big_op(cmd) {
            return Some(MathNode::BigOp {
                glyph: glyph.to_string(),
                is_text_op: false,
                default_limits,
            });
        }

        // 9. Symbol table (checked before text operators so `\div` -> `÷`, `\Re` -> `ℜ`, `\Im` -> `ℑ`)
        if let Some(info) = lookup_symbol(cmd) {
            return Some(plain_sym(info.glyph.to_string(), info.kind, info.italic));
        }

        // 10. Named text operators (\sin, \cos, \lim, \max, ...)
        if let Some(label) = is_text_operator(cmd) {
            return Some(MathNode::BigOp {
                glyph: label.to_string(),
                is_text_op: true,
                default_limits: is_limits_text_operator(cmd),
            });
        }

        // 11. Graceful fallback for unknown commands: preserve readable text.
        Some(plain_sym(format!("\\{cmd}"), AtomKind::Ord, false))
    }

    fn parse_not(&mut self) -> MathNode {
        self.skip_ws();
        if self.peek() == Some('\\') {
            let saved = self.pos;
            self.pos += 1;
            let next_cmd = self.read_command_name();
            let negated = match next_cmd {
                "in" => Some(("∉", AtomKind::Rel)),
                "ni" | "owns" => Some(("∌", AtomKind::Rel)),
                "subset" => Some(("⊄", AtomKind::Rel)),
                "supset" => Some(("⊅", AtomKind::Rel)),
                "subseteq" => Some(("⊈", AtomKind::Rel)),
                "supseteq" => Some(("⊉", AtomKind::Rel)),
                "sqsubseteq" => Some(("⋢", AtomKind::Rel)),
                "sqsupseteq" => Some(("⋣", AtomKind::Rel)),
                "equiv" => Some(("≢", AtomKind::Rel)),
                "approx" => Some(("≉", AtomKind::Rel)),
                "sim" => Some(("≁", AtomKind::Rel)),
                "simeq" => Some(("≄", AtomKind::Rel)),
                "cong" => Some(("≇", AtomKind::Rel)),
                "le" | "leq" | "leqslant" => Some(("≰", AtomKind::Rel)),
                "ge" | "geq" | "geqslant" => Some(("≱", AtomKind::Rel)),
                "prec" => Some(("⊀", AtomKind::Rel)),
                "succ" => Some(("⊁", AtomKind::Rel)),
                "preceq" => Some(("⋠", AtomKind::Rel)),
                "succeq" => Some(("⋡", AtomKind::Rel)),
                "mid" => Some(("∤", AtomKind::Rel)),
                "parallel" => Some(("∦", AtomKind::Rel)),
                "vdash" => Some(("⊬", AtomKind::Rel)),
                "models" | "vDash" => Some(("⊭", AtomKind::Rel)),
                "to" | "rightarrow" => Some(("↛", AtomKind::Rel)),
                "gets" | "leftarrow" => Some(("↚", AtomKind::Rel)),
                "leftrightarrow" => Some(("↮", AtomKind::Rel)),
                "Rightarrow" => Some(("⇏", AtomKind::Rel)),
                "Leftarrow" => Some(("⇍", AtomKind::Rel)),
                "Leftrightarrow" => Some(("⇎", AtomKind::Rel)),
                "exists" => Some(("∄", AtomKind::Ord)),
                _ => None,
            };
            if let Some((glyph, kind)) = negated {
                return plain_sym(glyph.to_string(), kind, false);
            }
            if let Some(info) = lookup_symbol(next_cmd) {
                return plain_sym(format!("{}\u{0338}", info.glyph), info.kind, info.italic);
            }
            self.pos = saved;
            return plain_sym("¬".to_string(), AtomKind::Ord, false);
        }

        match self.peek() {
            Some('=') => {
                self.pos += 1;
                plain_sym("≠".to_string(), AtomKind::Rel, false)
            }
            Some('<') => {
                self.pos += 1;
                plain_sym("≮".to_string(), AtomKind::Rel, false)
            }
            Some('>') => {
                self.pos += 1;
                plain_sym("≯".to_string(), AtomKind::Rel, false)
            }
            Some('|') => {
                self.pos += 1;
                plain_sym("∤".to_string(), AtomKind::Rel, false)
            }
            _ => plain_sym("¬".to_string(), AtomKind::Ord, false),
        }
    }

    fn parse_delim(&mut self) -> DelimKind {
        self.skip_ws();
        let Some(ch) = self.peek() else {
            return DelimKind::None;
        };
        match ch {
            '.' => {
                self.pos += 1;
                DelimKind::None
            }
            '(' => {
                self.pos += 1;
                DelimKind::ParenLeft
            }
            ')' => {
                self.pos += 1;
                DelimKind::ParenRight
            }
            '[' => {
                self.pos += 1;
                DelimKind::BracketLeft
            }
            ']' => {
                self.pos += 1;
                DelimKind::BracketRight
            }
            '|' => {
                self.pos += 1;
                DelimKind::Vert
            }
            '/' => {
                self.pos += 1;
                DelimKind::Slash
            }
            '\\' => {
                self.pos += 1;
                let cmd = self.read_command_name();
                match cmd {
                    "{" | "lbrace" => DelimKind::BraceLeft,
                    "}" | "rbrace" => DelimKind::BraceRight,
                    "|" | "Vert" | "lVert" | "rVert" => DelimKind::DoubleVert,
                    "vert" | "lvert" | "rvert" => DelimKind::Vert,
                    "langle" => DelimKind::AngleLeft,
                    "rangle" => DelimKind::AngleRight,
                    "lfloor" => DelimKind::FloorLeft,
                    "rfloor" => DelimKind::FloorRight,
                    "lceil" => DelimKind::CeilLeft,
                    "rceil" => DelimKind::CeilRight,
                    "backslash" => DelimKind::Backslash,
                    "lbrack" => DelimKind::BracketLeft,
                    "rbrack" => DelimKind::BracketRight,
                    _ => DelimKind::None,
                }
            }
            _ => DelimKind::None,
        }
    }

    fn parse_env(&mut self) -> MathNode {
        let env_raw = self.parse_raw_group();
        let env = env_raw.trim();

        if self.depth >= MAX_DEPTH {
            return MathNode::Row(Vec::new());
        }

        // Single-expression display environments.
        if matches!(env, "equation" | "equation*") {
            let body = self.parse_group_seq(StopMode::EnvEnd);
            if self.peek_command() == Some("end") {
                self.consume_command();
                let _ = self.parse_raw_group();
            }
            return body;
        }

        // Consume `{lcc}` column specification for `array`.
        let explicit_aligns = if env == "array" {
            let spec = self.parse_raw_group();
            Some(parse_array_col_spec(&spec))
        } else {
            None
        };

        let (kind, is_display_cells) = match env {
            "matrix" | "smallmatrix" | "array" => (MatrixKind::Plain, false),
            "pmatrix" => (MatrixKind::Paren, false),
            "bmatrix" => (MatrixKind::Bracket, false),
            "Bmatrix" => (MatrixKind::Brace, false),
            "vmatrix" => (MatrixKind::Vert, false),
            "Vmatrix" => (MatrixKind::DoubleVert, false),
            "cases" => (MatrixKind::Cases, false),
            "dcases" => (MatrixKind::Cases, true),
            "align" | "align*" | "aligned" | "eqnarray" | "eqnarray*" | "split" => {
                (MatrixKind::Aligned, false)
            }
            "gather" | "gather*" | "gathered" | "multline" | "multline*" => {
                (MatrixKind::Gathered, false)
            }
            _ => (MatrixKind::Plain, false),
        };

        let mut rows: Vec<Vec<MathNode>> = Vec::new();
        let mut current_row: Vec<MathNode> = Vec::new();

        self.depth += 1;
        loop {
            let mut cell = self.parse_seq(StopMode::EnvCell);
            if is_display_cells && !is_empty_node(&cell) {
                cell = MathNode::Row(vec![MathNode::StyleSwitch(MathStyle::Display), cell]);
            }
            current_row.push(cell);

            self.skip_ws();
            if self.peek() == Some('&') {
                self.pos += 1;
                continue;
            }
            if let Some(cmd) = self.peek_command() {
                if matches!(cmd, "\\" | "cr") {
                    self.consume_command();
                    if self.peek() == Some('*') {
                        self.pos += 1;
                    }
                    self.skip_optional_row_spacing();
                    rows.push(std::mem::take(&mut current_row));
                    continue;
                }
                if cmd == "end" {
                    self.consume_command();
                    let _ = self.parse_raw_group();
                    rows.push(std::mem::take(&mut current_row));
                    break;
                }
            }
            // EOF recovery when `\end{...}` is missing.
            rows.push(std::mem::take(&mut current_row));
            break;
        }
        self.depth -= 1;

        // Drop a trailing completely empty row caused by a trailing `\\` right before `\end{...}`.
        if rows.len() > 1
            && let Some(last) = rows.last()
            && last.len() == 1
            && is_empty_node(&last[0])
        {
            rows.pop();
        }

        let max_cols = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
        let col_aligns = if let Some(mut aligns) = explicit_aligns {
            while aligns.len() < max_cols {
                aligns.push('c');
            }
            aligns
        } else {
            match kind {
                MatrixKind::Aligned => {
                    if matches!(env, "eqnarray" | "eqnarray*") {
                        (0..max_cols)
                            .map(|i| match i {
                                0 => 'r',
                                1 => 'c',
                                _ => 'l',
                            })
                            .collect()
                    } else {
                        (0..max_cols)
                            .map(|i| if i % 2 == 0 { 'r' } else { 'l' })
                            .collect()
                    }
                }
                MatrixKind::Cases => vec!['l'; max_cols.max(2)],
                _ => vec!['c'; max_cols],
            }
        };

        MathNode::Matrix {
            kind,
            rows,
            col_aligns,
        }
    }

    fn parse_substack(&mut self) -> MathNode {
        self.skip_ws();
        if self.peek() != Some('{') || self.depth >= MAX_DEPTH {
            return self.parse_arg();
        }
        self.pos += 1;
        self.depth += 1;
        let mut rows: Vec<Vec<MathNode>> = Vec::new();
        loop {
            let cell = self.parse_seq(StopMode::Substack);
            rows.push(vec![cell]);
            self.skip_ws();
            if self.peek() == Some('}') {
                self.pos += 1;
                break;
            }
            if let Some(cmd) = self.peek_command()
                && matches!(cmd, "\\" | "cr")
            {
                self.consume_command();
                self.skip_optional_row_spacing();
                continue;
            }
            break;
        }
        self.depth -= 1;

        if rows.len() > 1
            && let Some(last) = rows.last()
            && last.len() == 1
            && is_empty_node(&last[0])
        {
            rows.pop();
        }

        MathNode::Matrix {
            kind: MatrixKind::Gathered,
            rows,
            col_aligns: vec!['c'],
        }
    }

    /// Consumes an optional inline `[4pt]` row-spacing argument after `\\`.
    fn skip_optional_row_spacing(&mut self) {
        self.skip_inline_spaces();
        if self.peek() != Some('[') {
            return;
        }
        self.pos += 1;
        while let Some(ch) = self.next_char() {
            if ch == ']' {
                break;
            }
        }
    }

    /// Reads either `{1em}` or a bare TeX dimension like `3mu`, `-2pt`, `0.5em`.
    fn parse_dimen(&mut self) -> String {
        self.skip_ws();
        if self.peek() == Some('{') {
            return self.parse_raw_group();
        }
        let start = self.pos;
        if matches!(self.peek(), Some('+' | '-')) {
            self.pos += 1;
        }
        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() || ch == '.' {
                self.pos += 1;
            } else {
                break;
            }
        }
        self.skip_inline_spaces();
        let unit_start = self.pos;
        while let Some(ch) = self.peek() {
            if ch.is_ascii_alphabetic() && self.pos - unit_start < 2 {
                self.pos += 1;
            } else {
                break;
            }
        }
        self.src[start..self.pos].to_string()
    }
}

fn plain_sym(text: String, kind: AtomKind, italic: bool) -> MathNode {
    MathNode::Symbol {
        text,
        kind,
        italic,
        bold: false,
        mono: false,
        sans: false,
    }
}

fn wrap_row(mut items: Vec<MathNode>) -> MathNode {
    if items.len() == 1 {
        items.pop().unwrap_or_else(|| MathNode::Row(Vec::new()))
    } else {
        MathNode::Row(items)
    }
}

fn combine_nodes(a: MathNode, b: MathNode) -> MathNode {
    match a {
        MathNode::Row(mut v) => {
            v.push(b);
            MathNode::Row(v)
        }
        other => MathNode::Row(vec![other, b]),
    }
}

fn is_empty_node(node: &MathNode) -> bool {
    matches!(node, MathNode::Row(v) if v.is_empty())
}

fn char_to_symbol(ch: char) -> MathNode {
    match ch {
        'a'..='z' | 'A'..='Z' => plain_sym(ch.to_string(), AtomKind::Ord, true),
        '0'..='9' => plain_sym(ch.to_string(), AtomKind::Ord, false),
        '+' => plain_sym("+".to_string(), AtomKind::Bin, false),
        '-' => plain_sym("−".to_string(), AtomKind::Bin, false),
        '*' => plain_sym("∗".to_string(), AtomKind::Bin, false),
        '=' | '<' | '>' => plain_sym(ch.to_string(), AtomKind::Rel, false),
        ',' | ';' | ':' => plain_sym(ch.to_string(), AtomKind::Punct, false),
        '(' | '[' => plain_sym(ch.to_string(), AtomKind::Open, false),
        ')' | ']' => plain_sym(ch.to_string(), AtomKind::Close, false),
        'α'..='ω' | 'ϵ' | 'ϑ' | 'ϰ' | 'ϖ' | 'ϱ' | 'ϕ' | 'ϝ' => {
            plain_sym(ch.to_string(), AtomKind::Ord, true)
        }
        '±' | '∓' | '×' | '÷' | '⋅' | '−' | '∪' | '∩' | '⊕' | '⊗' => {
            plain_sym(ch.to_string(), AtomKind::Bin, false)
        }
        '≤' | '≥' | '≠' | '≈' | '≡' | '∈' | '∉' | '⊂' | '⊆' | '→' | '←' | '↔' | '⇒' | '⇐' | '⇔' => {
            plain_sym(ch.to_string(), AtomKind::Rel, false)
        }
        _ => plain_sym(ch.to_string(), AtomKind::Ord, false),
    }
}

fn command_to_accent(cmd: &str) -> Option<AccentKind> {
    let kind = match cmd {
        "hat" => AccentKind::Hat,
        "widehat" => AccentKind::WideHat,
        "tilde" => AccentKind::Tilde,
        "widetilde" => AccentKind::WideTilde,
        "bar" => AccentKind::Bar,
        "overline" => AccentKind::Overline,
        "underline" => AccentKind::Underline,
        "vec" => AccentKind::Vec,
        "overrightarrow" => AccentKind::OverRightArrow,
        "overleftarrow" => AccentKind::OverLeftArrow,
        "dot" => AccentKind::Dot,
        "ddot" => AccentKind::DDot,
        "dddot" => AccentKind::DDDot,
        "acute" => AccentKind::Acute,
        "grave" => AccentKind::Grave,
        "breve" => AccentKind::Breve,
        "check" => AccentKind::Check,
        "overbrace" => AccentKind::Overbrace,
        "underbrace" => AccentKind::Underbrace,
        "cancel" | "bcancel" | "xcancel" => AccentKind::Cancel,
        _ => return None,
    };
    Some(kind)
}

fn is_closing_delim(delim: DelimKind) -> bool {
    matches!(
        delim,
        DelimKind::ParenRight
            | DelimKind::BracketRight
            | DelimKind::BraceRight
            | DelimKind::AngleRight
            | DelimKind::FloorRight
            | DelimKind::CeilRight
    )
}

fn delim_to_symbol(delim: DelimKind) -> Option<MathNode> {
    let (glyph, kind) = match delim {
        DelimKind::None => return None,
        DelimKind::ParenLeft => ("(", AtomKind::Open),
        DelimKind::ParenRight => (")", AtomKind::Close),
        DelimKind::BracketLeft => ("[", AtomKind::Open),
        DelimKind::BracketRight => ("]", AtomKind::Close),
        DelimKind::BraceLeft => ("{", AtomKind::Open),
        DelimKind::BraceRight => ("}", AtomKind::Close),
        DelimKind::Vert => ("|", AtomKind::Rel),
        DelimKind::DoubleVert => ("‖", AtomKind::Rel),
        DelimKind::AngleLeft => ("⟨", AtomKind::Open),
        DelimKind::AngleRight => ("⟩", AtomKind::Close),
        DelimKind::FloorLeft => ("⌊", AtomKind::Open),
        DelimKind::FloorRight => ("⌋", AtomKind::Close),
        DelimKind::CeilLeft => ("⌈", AtomKind::Open),
        DelimKind::CeilRight => ("⌉", AtomKind::Close),
        DelimKind::Slash => ("/", AtomKind::Ord),
        DelimKind::Backslash => ("\\", AtomKind::Ord),
    };
    Some(plain_sym(glyph.to_string(), kind, false))
}

fn parse_array_col_spec(spec: &str) -> Vec<char> {
    let mut aligns = Vec::new();
    let mut chars = spec.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            'l' | 'c' | 'r' => aligns.push(ch),
            '@' if chars.peek() == Some(&'{') => {
                // Skip `@{...}` inter-column expression.
                chars.next();
                let mut depth = 1usize;
                for c in chars.by_ref() {
                    if c == '{' {
                        depth += 1;
                    } else if c == '}' {
                        depth -= 1;
                        if depth == 0 {
                            break;
                        }
                    }
                }
            }
            _ => {}
        }
    }
    if aligns.is_empty() {
        aligns.push('c');
    }
    aligns
}

fn parse_length_em(raw: &str) -> f32 {
    let s = raw.trim();
    if s.is_empty() {
        return 0.5;
    }
    let num_end = s
        .bytes()
        .enumerate()
        .take_while(|&(i, b)| {
            b.is_ascii_digit() || b == b'.' || (i == 0 && (b == b'+' || b == b'-'))
        })
        .map(|(i, _)| i + 1)
        .last()
        .unwrap_or(0);
    let Ok(val) = s[..num_end].parse::<f32>() else {
        return 0.5;
    };
    let unit = s[num_end..].trim().to_ascii_lowercase();
    let em = match unit.as_str() {
        "em" | "" => val,
        "ex" => val * 0.5,
        "mu" => val / 18.0,
        "pt" => val / 10.0,
        "px" => val / 12.0,
        "cm" => val * 2.835,
        "mm" => val * 0.2835,
        "in" => val * 7.2,
        _ => val,
    };
    em.clamp(-10.0, 20.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_scripts_primes_and_limits() {
        let ast = parse_latex(r"x_i^2");
        assert!(matches!(
            ast,
            MathNode::Scripts {
                sub: Some(_),
                sup: Some(_),
                limits: None,
                ..
            }
        ));

        let ast_rev = parse_latex(r"x^2_i");
        assert!(matches!(
            ast_rev,
            MathNode::Scripts {
                sub: Some(_),
                sup: Some(_),
                ..
            }
        ));

        let prime_ast = parse_latex("f''(x)");
        let MathNode::Row(items) = prime_ast else {
            panic!("expected Row");
        };
        match &items[0] {
            MathNode::Scripts { sup: Some(sup), .. } => match sup.as_ref() {
                MathNode::Symbol { text, .. } => assert_eq!(text, "″"),
                other => panic!("expected prime symbol, got {other:?}"),
            },
            other => panic!("expected Scripts, got {other:?}"),
        }

        let lim_ast = parse_latex(r"\int\limits_0^1");
        assert!(matches!(
            lim_ast,
            MathNode::Scripts {
                limits: Some(true),
                sub: Some(_),
                sup: Some(_),
                ..
            }
        ));
    }

    #[test]
    fn parses_fractions_infix_and_roots() {
        let frac = parse_latex(r"\dfrac{a+b}{c}");
        assert!(matches!(
            frac,
            MathNode::Frac {
                bar: true,
                force_style: Some(MathStyle::Display),
                ..
            }
        ));

        let over = parse_latex(r"{a \over b}");
        assert!(matches!(over, MathNode::Frac { bar: true, .. }));

        let choose = parse_latex(r"{n \choose k}");
        assert!(matches!(
            choose,
            MathNode::Delimited {
                left: DelimKind::ParenLeft,
                right: DelimKind::ParenRight,
                ..
            }
        ));

        let root = parse_latex(r"\sqrt[3]{x+1}");
        assert!(matches!(root, MathNode::Sqrt { index: Some(_), .. }));
    }

    #[test]
    fn parses_delimiters_and_sized_delimiters() {
        let del = parse_latex(r"\left( x \middle| y \right]");
        assert!(matches!(
            del,
            MathNode::Delimited {
                left: DelimKind::ParenLeft,
                right: DelimKind::BracketRight,
                ..
            }
        ));

        let big = parse_latex(r"\Bigg\{");
        match big {
            MathNode::Delimited {
                left: DelimKind::BraceLeft,
                min_scale,
                ..
            } => assert!((min_scale - 2.3).abs() < 0.01),
            other => panic!("expected Delimited, got {other:?}"),
        }
    }

    #[test]
    fn parses_environments_and_array_spec() {
        let arr = parse_latex(r"\begin{array}{lcc} a & b & c \\[4pt] d & e & f \\ \end{array}");
        match arr {
            MathNode::Matrix {
                kind: MatrixKind::Plain,
                rows,
                col_aligns,
            } => {
                assert_eq!(rows.len(), 2);
                assert_eq!(rows[0].len(), 3);
                assert_eq!(col_aligns, vec!['l', 'c', 'c']);
            }
            other => panic!("expected Matrix, got {other:?}"),
        }

        let align = parse_latex(r"\begin{align*} x &= 1 \\ y &= 2 \end{align*}");
        match align {
            MathNode::Matrix {
                kind: MatrixKind::Aligned,
                rows,
                col_aligns,
            } => {
                assert_eq!(rows.len(), 2);
                assert_eq!(col_aligns, vec!['r', 'l']);
            }
            other => panic!("expected Aligned Matrix, got {other:?}"),
        }
    }

    #[test]
    fn parses_text_overbrace_not_tags_and_pmod() {
        let txt = parse_latex(r"\text{if } x > 0");
        match txt {
            MathNode::Row(items) => {
                assert!(matches!(&items[0], MathNode::Text(s) if s == "if "));
            }
            other => panic!("expected Row, got {other:?}"),
        }

        let ob = parse_latex(r"\overbrace{a+b}^{n}");
        assert!(matches!(
            ob,
            MathNode::OverUnder {
                over: Some(_),
                under: None,
                ..
            }
        ));

        let neq = parse_latex(r"\not=");
        assert!(matches!(neq, MathNode::Symbol { text, .. } if text == "≠"));

        let notin = parse_latex(r"\not\in");
        assert!(matches!(notin, MathNode::Symbol { text, .. } if text == "∉"));

        let tag = parse_latex(r"\tag{1}");
        assert!(matches!(tag, MathNode::Tag(s) if s == "(1)"));

        let tag_star = parse_latex(r"\tag*{A}");
        assert!(matches!(tag_star, MathNode::Tag(s) if s == "A"));

        let op_star = parse_latex(r"\operatorname*{arg\,max}");
        assert!(matches!(
            op_star,
            MathNode::BigOp {
                is_text_op: true,
                default_limits: true,
                ..
            }
        ));

        let div_ast = parse_latex(r"a \div b");
        match div_ast {
            MathNode::Row(items) => {
                assert!(
                    matches!(&items[1], MathNode::Symbol { text, kind: AtomKind::Bin, .. } if text == "÷")
                );
            }
            other => panic!("expected Row, got {other:?}"),
        }
    }

    #[test]
    fn never_panics_on_malformed_or_deeply_nested_input() {
        let cases = [
            "",
            "{",
            "}}}",
            r"\frac",
            r"\frac{a}",
            r"\left( x + y",
            r"\right)",
            r"\begin{pmatrix} a & b",
            r"\end{pmatrix}",
            r"\sqrt[3",
            r"\unknowncmd{x}",
            r"x^",
            r"x_",
            r"\",
            r"\not",
            r"\hspace{invalid}",
        ];
        for input in cases {
            let _ = parse_latex(input);
        }

        // Deep recursion stress test (200 nested braces and fracs).
        let deep_braces = format!("{}{}", "{".repeat(200), "}".repeat(200));
        let _ = parse_latex(&deep_braces);

        let deep_fracs = format!("{}{}", r"\frac{1}{".repeat(150), "}".repeat(150));
        let _ = parse_latex(&deep_fracs);
    }
}
