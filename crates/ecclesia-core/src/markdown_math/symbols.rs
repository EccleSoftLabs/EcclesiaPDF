//! LaTeX math symbol tables, operator classifications, and Unicode math-alphabet mappings.

/// TeX atom classification used for mathematical spacing rules between adjacent elements.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AtomKind {
    /// Ordinary symbol, variable, digit, or Greek letter.
    Ord,
    /// Binary operator (`+`, `-`, `\pm`, `\times`, `\cdot`, `\cup`, `\cap`, ...).
    Bin,
    /// Relation (`=`, `<`, `>`, `\le`, `\ge`, `\neq`, `\approx`, `\in`, `\subset`, `\to`, ...).
    Rel,
    /// Large operator (`\sum`, `\prod`, `\int`, ...).
    Op,
    /// Opening delimiter (`(`, `[`, `\{`, `\langle`, ...).
    Open,
    /// Closing delimiter (`)`, `]`, `\}`, `\rangle`, ...).
    Close,
    /// Punctuation (`,`, `;`, `:`).
    Punct,
}

/// Metadata for a single LaTeX symbol command.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SymbolInfo {
    /// Unicode glyph string rendered for this command.
    pub(crate) glyph: &'static str,
    /// TeX atom spacing class.
    pub(crate) kind: AtomKind,
    /// Whether the symbol is italicized by default in normal math mode.
    pub(crate) italic: bool,
}

const fn sym(glyph: &'static str, kind: AtomKind, italic: bool) -> SymbolInfo {
    SymbolInfo {
        glyph,
        kind,
        italic,
    }
}

/// Looks up a LaTeX control sequence name (without leading `\`) in the math symbol table.
pub(crate) fn lookup_symbol(cmd: &str) -> Option<SymbolInfo> {
    let info = match cmd {
        // ---------------------------------------------------------------------
        // Lowercase Greek (italic ordinary symbols)
        // ---------------------------------------------------------------------
        "alpha" => sym("α", AtomKind::Ord, true),
        "beta" => sym("β", AtomKind::Ord, true),
        "gamma" => sym("γ", AtomKind::Ord, true),
        "delta" => sym("δ", AtomKind::Ord, true),
        "epsilon" => sym("ϵ", AtomKind::Ord, true),
        "varepsilon" => sym("ε", AtomKind::Ord, true),
        "zeta" => sym("ζ", AtomKind::Ord, true),
        "eta" => sym("η", AtomKind::Ord, true),
        "theta" => sym("θ", AtomKind::Ord, true),
        "vartheta" => sym("ϑ", AtomKind::Ord, true),
        "iota" => sym("ι", AtomKind::Ord, true),
        "kappa" => sym("κ", AtomKind::Ord, true),
        "varkappa" => sym("ϰ", AtomKind::Ord, true),
        "lambda" => sym("λ", AtomKind::Ord, true),
        "mu" => sym("μ", AtomKind::Ord, true),
        "nu" => sym("ν", AtomKind::Ord, true),
        "xi" => sym("ξ", AtomKind::Ord, true),
        "omicron" => sym("ο", AtomKind::Ord, true),
        "pi" => sym("π", AtomKind::Ord, true),
        "varpi" => sym("ϖ", AtomKind::Ord, true),
        "rho" => sym("ρ", AtomKind::Ord, true),
        "varrho" => sym("ϱ", AtomKind::Ord, true),
        "sigma" => sym("σ", AtomKind::Ord, true),
        "varsigma" => sym("ς", AtomKind::Ord, true),
        "tau" => sym("τ", AtomKind::Ord, true),
        "upsilon" => sym("υ", AtomKind::Ord, true),
        "phi" => sym("ϕ", AtomKind::Ord, true),
        "varphi" => sym("φ", AtomKind::Ord, true),
        "chi" => sym("χ", AtomKind::Ord, true),
        "psi" => sym("ψ", AtomKind::Ord, true),
        "omega" => sym("ω", AtomKind::Ord, true),
        "digamma" => sym("ϝ", AtomKind::Ord, true),

        // ---------------------------------------------------------------------
        // Uppercase Greek (upright standard, italic `var*` variants)
        // ---------------------------------------------------------------------
        "Alpha" => sym("Α", AtomKind::Ord, false),
        "Beta" => sym("Β", AtomKind::Ord, false),
        "Gamma" => sym("Γ", AtomKind::Ord, false),
        "Delta" => sym("Δ", AtomKind::Ord, false),
        "Epsilon" => sym("Ε", AtomKind::Ord, false),
        "Zeta" => sym("Ζ", AtomKind::Ord, false),
        "Eta" => sym("Η", AtomKind::Ord, false),
        "Theta" => sym("Θ", AtomKind::Ord, false),
        "Iota" => sym("Ι", AtomKind::Ord, false),
        "Kappa" => sym("Κ", AtomKind::Ord, false),
        "Lambda" => sym("Λ", AtomKind::Ord, false),
        "Mu" => sym("Μ", AtomKind::Ord, false),
        "Nu" => sym("Ν", AtomKind::Ord, false),
        "Xi" => sym("Ξ", AtomKind::Ord, false),
        "Omicron" => sym("Ο", AtomKind::Ord, false),
        "Pi" => sym("Π", AtomKind::Ord, false),
        "Rho" => sym("Ρ", AtomKind::Ord, false),
        "Sigma" => sym("Σ", AtomKind::Ord, false),
        "Tau" => sym("Τ", AtomKind::Ord, false),
        "Upsilon" => sym("Υ", AtomKind::Ord, false),
        "Phi" => sym("Φ", AtomKind::Ord, false),
        "Chi" => sym("Χ", AtomKind::Ord, false),
        "Psi" => sym("Ψ", AtomKind::Ord, false),
        "Omega" => sym("Ω", AtomKind::Ord, false),

        "varGamma" => sym("Γ", AtomKind::Ord, true),
        "varDelta" => sym("Δ", AtomKind::Ord, true),
        "varTheta" => sym("Θ", AtomKind::Ord, true),
        "varLambda" => sym("Λ", AtomKind::Ord, true),
        "varXi" => sym("Ξ", AtomKind::Ord, true),
        "varPi" => sym("Π", AtomKind::Ord, true),
        "varSigma" => sym("Σ", AtomKind::Ord, true),
        "varUpsilon" => sym("Υ", AtomKind::Ord, true),
        "varPhi" => sym("Φ", AtomKind::Ord, true),
        "varPsi" => sym("Ψ", AtomKind::Ord, true),
        "varOmega" => sym("Ω", AtomKind::Ord, true),

        // ---------------------------------------------------------------------
        // Binary operators
        // ---------------------------------------------------------------------
        "pm" => sym("±", AtomKind::Bin, false),
        "mp" => sym("∓", AtomKind::Bin, false),
        "times" => sym("×", AtomKind::Bin, false),
        "div" => sym("÷", AtomKind::Bin, false),
        "cdot" | "centerdot" => sym("⋅", AtomKind::Bin, false),
        "ast" => sym("∗", AtomKind::Bin, false),
        "star" => sym("⋆", AtomKind::Bin, false),
        "circ" => sym("∘", AtomKind::Bin, false),
        "bullet" => sym("∙", AtomKind::Bin, false),
        "oplus" => sym("⊕", AtomKind::Bin, false),
        "ominus" => sym("⊖", AtomKind::Bin, false),
        "otimes" => sym("⊗", AtomKind::Bin, false),
        "oslash" => sym("⊘", AtomKind::Bin, false),
        "odot" => sym("⊙", AtomKind::Bin, false),
        "cup" => sym("∪", AtomKind::Bin, false),
        "cap" => sym("∩", AtomKind::Bin, false),
        "uplus" => sym("⊎", AtomKind::Bin, false),
        "sqcap" => sym("⊓", AtomKind::Bin, false),
        "sqcup" => sym("⊔", AtomKind::Bin, false),
        "vee" | "lor" => sym("∨", AtomKind::Bin, false),
        "wedge" | "land" => sym("∧", AtomKind::Bin, false),
        "setminus" | "smallsetminus" => sym("∖", AtomKind::Bin, false),
        "wr" => sym("≀", AtomKind::Bin, false),
        "dagger" => sym("†", AtomKind::Bin, false),
        "ddagger" => sym("‡", AtomKind::Bin, false),
        "amalg" => sym("⨿", AtomKind::Bin, false),
        "diamond" => sym("⋄", AtomKind::Bin, false),
        "bigcirc" => sym("◯", AtomKind::Bin, false),
        "triangleleft" => sym("◁", AtomKind::Bin, false),
        "triangleright" => sym("▷", AtomKind::Bin, false),
        "bigtriangleup" => sym("△", AtomKind::Bin, false),
        "bigtriangledown" => sym("▽", AtomKind::Bin, false),
        "ltimes" => sym("⋉", AtomKind::Bin, false),
        "rtimes" => sym("⋊", AtomKind::Bin, false),
        "leftthreetimes" => sym("⋋", AtomKind::Bin, false),
        "rightthreetimes" => sym("⋌", AtomKind::Bin, false),
        "curlywedge" => sym("⋏", AtomKind::Bin, false),
        "curlyvee" => sym("⋎", AtomKind::Bin, false),
        "circledast" => sym("⊛", AtomKind::Bin, false),
        "circledcirc" => sym("⊚", AtomKind::Bin, false),
        "circleddash" => sym("⊝", AtomKind::Bin, false),
        "boxplus" => sym("⊞", AtomKind::Bin, false),
        "boxminus" => sym("⊟", AtomKind::Bin, false),
        "boxtimes" => sym("⊠", AtomKind::Bin, false),
        "boxdot" => sym("⊡", AtomKind::Bin, false),
        "dotplus" => sym("∔", AtomKind::Bin, false),
        "divideontimes" => sym("⋇", AtomKind::Bin, false),
        "intercal" => sym("⊺", AtomKind::Bin, false),
        "barwedge" => sym("⊼", AtomKind::Bin, false),
        "veebar" => sym("⊻", AtomKind::Bin, false),
        "doublebarwedge" => sym("⌆", AtomKind::Bin, false),

        // ---------------------------------------------------------------------
        // Relations
        // ---------------------------------------------------------------------
        "le" | "leq" => sym("≤", AtomKind::Rel, false),
        "leqslant" => sym("⩽", AtomKind::Rel, false),
        "ge" | "geq" => sym("≥", AtomKind::Rel, false),
        "geqslant" => sym("⩾", AtomKind::Rel, false),
        "neq" | "ne" => sym("≠", AtomKind::Rel, false),
        "equiv" => sym("≡", AtomKind::Rel, false),
        "nequiv" => sym("≢", AtomKind::Rel, false),
        "approx" | "thickapprox" => sym("≈", AtomKind::Rel, false),
        "napprox" => sym("≉", AtomKind::Rel, false),
        "approxeq" => sym("≊", AtomKind::Rel, false),
        "cong" => sym("≅", AtomKind::Rel, false),
        "ncong" => sym("≇", AtomKind::Rel, false),
        "sim" | "thicksim" => sym("∼", AtomKind::Rel, false),
        "nsim" => sym("≁", AtomKind::Rel, false),
        "backsim" => sym("∽", AtomKind::Rel, false),
        "simeq" => sym("≃", AtomKind::Rel, false),
        "backsimeq" => sym("⋍", AtomKind::Rel, false),
        "asymp" => sym("≍", AtomKind::Rel, false),
        "propto" | "varpropto" => sym("∝", AtomKind::Rel, false),
        "doteq" => sym("≐", AtomKind::Rel, false),
        "doteqdot" | "Doteq" => sym("≑", AtomKind::Rel, false),
        "fallingdotseq" => sym("≒", AtomKind::Rel, false),
        "risingdotseq" => sym("≓", AtomKind::Rel, false),
        "eqcirc" => sym("≖", AtomKind::Rel, false),
        "circeq" => sym("≗", AtomKind::Rel, false),
        "triangleq" => sym("≜", AtomKind::Rel, false),
        "bumpeq" => sym("≏", AtomKind::Rel, false),
        "Bumpeq" => sym("≎", AtomKind::Rel, false),
        "ll" => sym("≪", AtomKind::Rel, false),
        "gg" => sym("≫", AtomKind::Rel, false),
        "lll" => sym("⋘", AtomKind::Rel, false),
        "ggg" => sym("⋙", AtomKind::Rel, false),
        "lessgtr" => sym("≶", AtomKind::Rel, false),
        "gtrless" => sym("≷", AtomKind::Rel, false),
        "lesssim" => sym("≲", AtomKind::Rel, false),
        "gtrsim" => sym("≳", AtomKind::Rel, false),
        "nless" => sym("≮", AtomKind::Rel, false),
        "ngtr" => sym("≯", AtomKind::Rel, false),
        "nleq" => sym("≰", AtomKind::Rel, false),
        "ngeq" => sym("≱", AtomKind::Rel, false),
        "prec" => sym("≺", AtomKind::Rel, false),
        "succ" => sym("≻", AtomKind::Rel, false),
        "preceq" => sym("⪯", AtomKind::Rel, false),
        "succeq" => sym("⪰", AtomKind::Rel, false),
        "preccurlyeq" => sym("≼", AtomKind::Rel, false),
        "succcurlyeq" => sym("≽", AtomKind::Rel, false),
        "precsim" => sym("≾", AtomKind::Rel, false),
        "succsim" => sym("≿", AtomKind::Rel, false),
        "in" => sym("∈", AtomKind::Rel, false),
        "notin" => sym("∉", AtomKind::Rel, false),
        "ni" | "owns" => sym("∋", AtomKind::Rel, false),
        "subset" => sym("⊂", AtomKind::Rel, false),
        "supset" => sym("⊃", AtomKind::Rel, false),
        "subseteq" => sym("⊆", AtomKind::Rel, false),
        "supseteq" => sym("⊇", AtomKind::Rel, false),
        "nsubseteq" => sym("⊈", AtomKind::Rel, false),
        "nsupseteq" => sym("⊉", AtomKind::Rel, false),
        "subsetneq" => sym("⊊", AtomKind::Rel, false),
        "supsetneq" => sym("⊋", AtomKind::Rel, false),
        "Subset" => sym("⋐", AtomKind::Rel, false),
        "Supset" => sym("⋑", AtomKind::Rel, false),
        "sqsubset" => sym("⊏", AtomKind::Rel, false),
        "sqsupset" => sym("⊐", AtomKind::Rel, false),
        "sqsubseteq" => sym("⊑", AtomKind::Rel, false),
        "sqsupseteq" => sym("⊒", AtomKind::Rel, false),
        "perp" => sym("⊥", AtomKind::Rel, false),
        "parallel" | "shortparallel" => sym("∥", AtomKind::Rel, false),
        "nparallel" => sym("∦", AtomKind::Rel, false),
        "mid" | "shortmid" => sym("∣", AtomKind::Rel, false),
        "nmid" => sym("∤", AtomKind::Rel, false),
        "vdash" => sym("⊢", AtomKind::Rel, false),
        "dashv" => sym("⊣", AtomKind::Rel, false),
        "models" | "vDash" => sym("⊨", AtomKind::Rel, false),
        "Vdash" => sym("⊩", AtomKind::Rel, false),
        "Vvdash" => sym("⊪", AtomKind::Rel, false),
        "nvdash" => sym("⊬", AtomKind::Rel, false),
        "nvDash" => sym("⊭", AtomKind::Rel, false),
        "bowtie" => sym("⋈", AtomKind::Rel, false),
        "smile" => sym("⌣", AtomKind::Rel, false),
        "frown" => sym("⌢", AtomKind::Rel, false),
        "coloneqq" | "coloneq" => sym("≔", AtomKind::Rel, false),
        "eqqcolon" | "eqcolon" => sym("≕", AtomKind::Rel, false),
        "between" => sym("≬", AtomKind::Rel, false),
        "pitchfork" => sym("⋔", AtomKind::Rel, false),

        // ---------------------------------------------------------------------
        // Arrows
        // ---------------------------------------------------------------------
        "to" | "rightarrow" => sym("→", AtomKind::Rel, false),
        "gets" | "leftarrow" => sym("←", AtomKind::Rel, false),
        "leftrightarrow" => sym("↔", AtomKind::Rel, false),
        "Rightarrow" => sym("⇒", AtomKind::Rel, false),
        "Leftarrow" => sym("⇐", AtomKind::Rel, false),
        "Leftrightarrow" => sym("⇔", AtomKind::Rel, false),
        "iff" | "Longleftrightarrow" => sym("⟺", AtomKind::Rel, false),
        "implies" | "Longrightarrow" => sym("⟹", AtomKind::Rel, false),
        "impliedby" | "Longleftarrow" => sym("⟸", AtomKind::Rel, false),
        "mapsto" => sym("↦", AtomKind::Rel, false),
        "longmapsto" => sym("⟼", AtomKind::Rel, false),
        "longrightarrow" => sym("⟶", AtomKind::Rel, false),
        "longleftarrow" => sym("⟵", AtomKind::Rel, false),
        "longleftrightarrow" => sym("⟷", AtomKind::Rel, false),
        "uparrow" => sym("↑", AtomKind::Rel, false),
        "downarrow" => sym("↓", AtomKind::Rel, false),
        "updownarrow" => sym("↕", AtomKind::Rel, false),
        "Uparrow" => sym("⇑", AtomKind::Rel, false),
        "Downarrow" => sym("⇓", AtomKind::Rel, false),
        "Updownarrow" => sym("⇕", AtomKind::Rel, false),
        "nearrow" => sym("↗", AtomKind::Rel, false),
        "searrow" => sym("↘", AtomKind::Rel, false),
        "swarrow" => sym("↙", AtomKind::Rel, false),
        "nwarrow" => sym("↖", AtomKind::Rel, false),
        "hookrightarrow" => sym("↪", AtomKind::Rel, false),
        "hookleftarrow" => sym("↩", AtomKind::Rel, false),
        "rightharpoonup" => sym("⇀", AtomKind::Rel, false),
        "rightharpoondown" => sym("⇁", AtomKind::Rel, false),
        "leftharpoonup" => sym("↼", AtomKind::Rel, false),
        "leftharpoondown" => sym("↽", AtomKind::Rel, false),
        "rightleftharpoons" => sym("⇌", AtomKind::Rel, false),
        "leftrightharpoons" => sym("⇋", AtomKind::Rel, false),
        "leadsto" | "rightsquigarrow" => sym("⇝", AtomKind::Rel, false),
        "leftrightsquigarrow" => sym("↭", AtomKind::Rel, false),
        "twoheadrightarrow" => sym("↠", AtomKind::Rel, false),
        "twoheadleftarrow" => sym("↞", AtomKind::Rel, false),
        "rightarrowtail" => sym("↣", AtomKind::Rel, false),
        "leftarrowtail" => sym("↢", AtomKind::Rel, false),
        "nrightarrow" => sym("↛", AtomKind::Rel, false),
        "nleftarrow" => sym("↚", AtomKind::Rel, false),
        "nleftrightarrow" => sym("↮", AtomKind::Rel, false),
        "nRightarrow" => sym("⇏", AtomKind::Rel, false),
        "nLeftarrow" => sym("⇍", AtomKind::Rel, false),
        "nLeftrightarrow" => sym("⇎", AtomKind::Rel, false),
        "circlearrowleft" => sym("↺", AtomKind::Rel, false),
        "circlearrowright" => sym("↻", AtomKind::Rel, false),
        "curvearrowleft" => sym("↶", AtomKind::Rel, false),
        "curvearrowright" => sym("↷", AtomKind::Rel, false),
        "upharpoonleft" => sym("↿", AtomKind::Rel, false),
        "upharpoonright" => sym("↾", AtomKind::Rel, false),
        "downharpoonleft" => sym("⇃", AtomKind::Rel, false),
        "downharpoonright" => sym("⇂", AtomKind::Rel, false),
        "dashrightarrow" => sym("⇢", AtomKind::Rel, false),
        "dashleftarrow" => sym("⇠", AtomKind::Rel, false),
        "Lsh" => sym("↰", AtomKind::Rel, false),
        "Rsh" => sym("↱", AtomKind::Rel, false),

        // ---------------------------------------------------------------------
        // Big operators (also accessible via `is_big_op`)
        // ---------------------------------------------------------------------
        "sum" => sym("∑", AtomKind::Op, false),
        "prod" => sym("∏", AtomKind::Op, false),
        "coprod" => sym("∐", AtomKind::Op, false),
        "int" | "smallint" => sym("∫", AtomKind::Op, false),
        "iint" => sym("∬", AtomKind::Op, false),
        "iiint" => sym("∭", AtomKind::Op, false),
        "iiiint" => sym("⨌", AtomKind::Op, false),
        "oint" => sym("∮", AtomKind::Op, false),
        "oiint" => sym("∯", AtomKind::Op, false),
        "oiiint" => sym("∰", AtomKind::Op, false),
        "bigcup" => sym("⋃", AtomKind::Op, false),
        "bigcap" => sym("⋂", AtomKind::Op, false),
        "bigvee" => sym("⋁", AtomKind::Op, false),
        "bigwedge" => sym("⋀", AtomKind::Op, false),
        "bigoplus" => sym("⨁", AtomKind::Op, false),
        "bigotimes" => sym("⨂", AtomKind::Op, false),
        "bigodot" => sym("⨀", AtomKind::Op, false),
        "bigsqcup" => sym("⨆", AtomKind::Op, false),
        "biguplus" => sym("⨄", AtomKind::Op, false),

        // ---------------------------------------------------------------------
        // Miscellaneous symbols, logic, geometry, dots, and escaped punctuation
        // ---------------------------------------------------------------------
        "infty" => sym("∞", AtomKind::Ord, false),
        "partial" => sym("∂", AtomKind::Ord, true),
        "nabla" => sym("∇", AtomKind::Ord, false),
        "forall" => sym("∀", AtomKind::Ord, false),
        "exists" => sym("∃", AtomKind::Ord, false),
        "nexists" => sym("∄", AtomKind::Ord, false),
        "neg" | "lnot" => sym("¬", AtomKind::Ord, false),
        "emptyset" | "varnothing" => sym("∅", AtomKind::Ord, false),
        "hbar" | "hslash" => sym("ℏ", AtomKind::Ord, false),
        "ell" => sym("ℓ", AtomKind::Ord, false),
        "wp" => sym("℘", AtomKind::Ord, false),
        "Re" => sym("ℜ", AtomKind::Ord, false),
        "Im" => sym("ℑ", AtomKind::Ord, false),
        "aleph" => sym("ℵ", AtomKind::Ord, false),
        "beth" => sym("ℶ", AtomKind::Ord, false),
        "gimel" => sym("ℷ", AtomKind::Ord, false),
        "daleth" => sym("ℸ", AtomKind::Ord, false),
        "imath" => sym("ı", AtomKind::Ord, true),
        "jmath" => sym("ȷ", AtomKind::Ord, true),
        "angle" => sym("∠", AtomKind::Ord, false),
        "measuredangle" => sym("∡", AtomKind::Ord, false),
        "sphericalangle" => sym("∢", AtomKind::Ord, false),
        "triangle" => sym("△", AtomKind::Ord, false),
        "triangledown" => sym("▽", AtomKind::Ord, false),
        "square" | "Box" => sym("□", AtomKind::Ord, false),
        "blacksquare" => sym("■", AtomKind::Ord, false),
        "lozenge" => sym("◊", AtomKind::Ord, false),
        "blacklozenge" => sym("◆", AtomKind::Ord, false),
        "prime" => sym("′", AtomKind::Ord, false),
        "backprime" => sym("‵", AtomKind::Ord, false),
        "surd" => sym("√", AtomKind::Ord, false),
        "top" => sym("⊤", AtomKind::Ord, false),
        "bot" => sym("⊥", AtomKind::Ord, false),
        "flat" => sym("♭", AtomKind::Ord, false),
        "natural" => sym("♮", AtomKind::Ord, false),
        "sharp" => sym("♯", AtomKind::Ord, false),
        "clubsuit" => sym("♣", AtomKind::Ord, false),
        "diamondsuit" => sym("♢", AtomKind::Ord, false),
        "heartsuit" => sym("♡", AtomKind::Ord, false),
        "spadesuit" => sym("♠", AtomKind::Ord, false),
        "ldots" | "dots" | "dotsc" | "dotsb" | "dotsm" | "dotsi" | "dotso" => {
            sym("…", AtomKind::Ord, false)
        }
        "cdots" => sym("⋯", AtomKind::Ord, false),
        "vdots" => sym("⋮", AtomKind::Ord, false),
        "ddots" => sym("⋱", AtomKind::Ord, false),
        "iddots" => sym("⋰", AtomKind::Ord, false),
        "therefore" => sym("∴", AtomKind::Rel, false),
        "because" => sym("∵", AtomKind::Rel, false),
        "degree" => sym("°", AtomKind::Ord, false),
        "checkmark" => sym("✓", AtomKind::Ord, false),
        "maltese" => sym("✠", AtomKind::Ord, false),
        "S" => sym("§", AtomKind::Ord, false),
        "P" => sym("¶", AtomKind::Ord, false),
        "pounds" | "mathsterling" => sym("£", AtomKind::Ord, false),
        "yen" => sym("¥", AtomKind::Ord, false),
        "euro" => sym("€", AtomKind::Ord, false),
        "copyright" => sym("©", AtomKind::Ord, false),
        "registered" | "circledR" => sym("®", AtomKind::Ord, false),
        "circledS" => sym("Ⓢ", AtomKind::Ord, false),
        "eth" => sym("ð", AtomKind::Ord, false),
        "mho" => sym("℧", AtomKind::Ord, false),
        "Finv" => sym("Ⅎ", AtomKind::Ord, false),
        "Game" => sym("⅁", AtomKind::Ord, false),
        "complement" => sym("∁", AtomKind::Ord, false),
        "diagup" => sym("╱", AtomKind::Ord, false),
        "diagdown" => sym("╲", AtomKind::Ord, false),
        "colon" => sym(":", AtomKind::Punct, false),
        "ldotp" => sym(".", AtomKind::Punct, false),
        "cdotp" => sym("·", AtomKind::Punct, false),

        // Standalone delimiter symbols
        "langle" => sym("⟨", AtomKind::Open, false),
        "rangle" => sym("⟩", AtomKind::Close, false),
        "lfloor" => sym("⌊", AtomKind::Open, false),
        "rfloor" => sym("⌋", AtomKind::Close, false),
        "lceil" => sym("⌈", AtomKind::Open, false),
        "rceil" => sym("⌉", AtomKind::Close, false),
        "lbrace" | "{" => sym("{", AtomKind::Open, false),
        "rbrace" | "}" => sym("}", AtomKind::Close, false),
        "lbrack" => sym("[", AtomKind::Open, false),
        "rbrack" => sym("]", AtomKind::Close, false),
        "vert" => sym("|", AtomKind::Ord, false),
        "lvert" => sym("|", AtomKind::Open, false),
        "rvert" => sym("|", AtomKind::Close, false),
        "Vert" | "|" => sym("‖", AtomKind::Ord, false),
        "lVert" => sym("‖", AtomKind::Open, false),
        "rVert" => sym("‖", AtomKind::Close, false),
        "backslash" => sym("\\", AtomKind::Ord, false),

        // Escaped literal characters
        "%" => sym("%", AtomKind::Ord, false),
        "$" => sym("$", AtomKind::Ord, false),
        "&" => sym("&", AtomKind::Ord, false),
        "#" => sym("#", AtomKind::Ord, false),
        "_" => sym("_", AtomKind::Ord, false),

        _ => return None,
    };
    Some(info)
}

/// Returns `(glyph, default_limits_above_below_in_display)` for LaTeX big operators.
pub(crate) fn is_big_op(cmd: &str) -> Option<(&'static str, bool)> {
    let entry = match cmd {
        "sum" => ("∑", true),
        "prod" => ("∏", true),
        "coprod" => ("∐", true),
        "int" | "smallint" => ("∫", false),
        "iint" => ("∬", false),
        "iiint" => ("∭", false),
        "iiiint" => ("⨌", false),
        "oint" => ("∮", false),
        "oiint" => ("∯", false),
        "oiiint" => ("∰", false),
        "bigcup" => ("⋃", true),
        "bigcap" => ("⋂", true),
        "bigvee" => ("⋁", true),
        "bigwedge" => ("⋀", true),
        "bigoplus" => ("⨁", true),
        "bigotimes" => ("⨂", true),
        "bigodot" => ("⨀", true),
        "bigsqcup" => ("⨆", true),
        "biguplus" => ("⨄", true),
        _ => return None,
    };
    Some(entry)
}

/// Returns the upright text label for standard LaTeX named math operators.
///
/// Note: `\div` (`÷`), `\Re` (`ℜ`), and `\Im` (`ℑ`) live in [`lookup_symbol`] which takes
/// precedence in the parser for `\div`, while `\Re` and `\Im` are handled according to standard
/// LaTeX symbol conventions.
pub(crate) fn is_text_operator(cmd: &str) -> Option<&'static str> {
    let label = match cmd {
        "sin" => "sin",
        "cos" => "cos",
        "tan" => "tan",
        "cot" => "cot",
        "sec" => "sec",
        "csc" => "csc",
        "arcsin" => "arcsin",
        "arccos" => "arccos",
        "arctan" => "arctan",
        "sinh" => "sinh",
        "cosh" => "cosh",
        "tanh" => "tanh",
        "coth" => "coth",
        "exp" => "exp",
        "ln" => "ln",
        "log" => "log",
        "lg" => "lg",
        "lim" => "lim",
        "limsup" => "lim sup",
        "liminf" => "lim inf",
        "sup" => "sup",
        "inf" => "inf",
        "max" => "max",
        "min" => "min",
        "arg" => "arg",
        "argmin" => "arg min",
        "argmax" => "arg max",
        "det" => "det",
        "dim" => "dim",
        "gcd" => "gcd",
        "hom" => "hom",
        "ker" => "ker",
        "deg" => "deg",
        "Pr" => "Pr",
        "mod" | "bmod" => "mod",
        "tr" => "tr",
        "rank" => "rank",
        "sgn" => "sgn",
        "sign" => "sign",
        "span" => "span",
        "diag" => "diag",
        "var" => "var",
        "Var" => "Var",
        "Cov" => "Cov",
        "curl" => "curl",
        "grad" => "grad",
        "Re" => "Re",
        "Im" => "Im",
        _ => return None,
    };
    Some(label)
}

/// Returns `true` if a text operator places subscripts/superscripts above and below in display mode.
pub(crate) fn is_limits_text_operator(cmd: &str) -> bool {
    matches!(
        cmd,
        "lim"
            | "limsup"
            | "liminf"
            | "sup"
            | "inf"
            | "max"
            | "min"
            | "det"
            | "gcd"
            | "Pr"
            | "argmin"
            | "argmax"
    )
}

/// Maps an ASCII letter or digit to its Unicode Mathematical Double-Struck (blackboard bold) glyph.
#[cfg(test)]
pub(crate) fn map_blackboard_bold(ch: char) -> Option<char> {
    match ch {
        'C' => Some('ℂ'),
        'H' => Some('ℍ'),
        'N' => Some('ℕ'),
        'P' => Some('ℙ'),
        'Q' => Some('ℚ'),
        'R' => Some('ℝ'),
        'Z' => Some('ℤ'),
        'A'..='Z' => char::from_u32(0x1D538 + (ch as u32 - 'A' as u32)),
        'a'..='z' => char::from_u32(0x1D552 + (ch as u32 - 'a' as u32)),
        '0'..='9' => char::from_u32(0x1D7D8 + (ch as u32 - '0' as u32)),
        _ => None,
    }
}

/// Maps an ASCII letter to its Unicode Mathematical Script (calligraphic) glyph.
#[cfg(test)]
pub(crate) fn map_calligraphic(ch: char) -> Option<char> {
    match ch {
        'B' => Some('ℬ'),
        'E' => Some('ℰ'),
        'F' => Some('ℱ'),
        'H' => Some('ℋ'),
        'I' => Some('ℐ'),
        'L' => Some('ℒ'),
        'M' => Some('ℳ'),
        'R' => Some('ℛ'),
        'A'..='Z' => char::from_u32(0x1D49C + (ch as u32 - 'A' as u32)),
        'e' => Some('ℯ'),
        'g' => Some('ℊ'),
        'o' => Some('ℴ'),
        'a'..='z' => char::from_u32(0x1D4B6 + (ch as u32 - 'a' as u32)),
        _ => None,
    }
}

/// Maps an ASCII letter to its Unicode Mathematical Fraktur glyph.
#[cfg(test)]
pub(crate) fn map_fraktur(ch: char) -> Option<char> {
    match ch {
        'C' => Some('ℭ'),
        'H' => Some('ℌ'),
        'I' => Some('ℑ'),
        'R' => Some('ℜ'),
        'Z' => Some('ℨ'),
        'A'..='Z' => char::from_u32(0x1D504 + (ch as u32 - 'A' as u32)),
        'a'..='z' => char::from_u32(0x1D51E + (ch as u32 - 'a' as u32)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn greek_letters_have_expected_italic_and_kind() {
        let alpha = lookup_symbol("alpha").expect("alpha");
        assert_eq!(alpha.glyph, "α");
        assert_eq!(alpha.kind, AtomKind::Ord);
        assert!(alpha.italic);

        let omega = lookup_symbol("Omega").expect("Omega");
        assert_eq!(omega.glyph, "Ω");
        assert_eq!(omega.kind, AtomKind::Ord);
        assert!(!omega.italic);

        let var_omega = lookup_symbol("varOmega").expect("varOmega");
        assert_eq!(var_omega.glyph, "Ω");
        assert!(var_omega.italic);

        let partial = lookup_symbol("partial").expect("partial");
        assert_eq!(partial.glyph, "∂");
        assert!(partial.italic);

        let nabla = lookup_symbol("nabla").expect("nabla");
        assert_eq!(nabla.glyph, "∇");
        assert!(!nabla.italic);
    }

    #[test]
    fn binary_relations_arrows_and_div() {
        let div = lookup_symbol("div").expect("div");
        assert_eq!(div.glyph, "÷");
        assert_eq!(div.kind, AtomKind::Bin);

        let le = lookup_symbol("le").expect("le");
        assert_eq!(le.glyph, "≤");
        assert_eq!(le.kind, AtomKind::Rel);

        let iff = lookup_symbol("iff").expect("iff");
        assert_eq!(iff.glyph, "⟺");
        assert_eq!(iff.kind, AtomKind::Rel);
    }

    #[test]
    fn big_ops_and_text_ops() {
        assert_eq!(is_big_op("sum"), Some(("∑", true)));
        assert_eq!(is_big_op("int"), Some(("∫", false)));
        assert_eq!(is_big_op("oint"), Some(("∮", false)));
        assert_eq!(is_big_op("bigcup"), Some(("⋃", true)));

        assert_eq!(is_text_operator("sin"), Some("sin"));
        assert_eq!(is_text_operator("lim"), Some("lim"));
        assert_eq!(is_text_operator("argmax"), Some("arg max"));
        assert!(is_limits_text_operator("lim"));
        assert!(is_limits_text_operator("argmax"));
        assert!(!is_limits_text_operator("sin"));
    }

    #[test]
    fn math_alphabet_mappings_cover_letterlike_holes() {
        assert_eq!(map_blackboard_bold('R'), Some('ℝ'));
        assert_eq!(map_blackboard_bold('C'), Some('ℂ'));
        assert_eq!(map_blackboard_bold('N'), Some('ℕ'));
        assert_eq!(map_blackboard_bold('Z'), Some('ℤ'));
        assert_eq!(map_blackboard_bold('Q'), Some('ℚ'));
        assert_eq!(map_blackboard_bold('E'), Some('𝔼'));
        assert_eq!(map_blackboard_bold('1'), Some('𝟙'));

        assert_eq!(map_calligraphic('A'), Some('𝒜'));
        assert_eq!(map_calligraphic('B'), Some('ℬ'));
        assert_eq!(map_calligraphic('L'), Some('ℒ'));
        assert_eq!(map_calligraphic('Z'), Some('𝒵'));
        assert_eq!(map_calligraphic('e'), Some('ℯ'));

        assert_eq!(map_fraktur('A'), Some('𝔄'));
        assert_eq!(map_fraktur('C'), Some('ℭ'));
        assert_eq!(map_fraktur('R'), Some('ℜ'));
        assert_eq!(map_fraktur('Z'), Some('ℨ'));
        assert_eq!(map_fraktur('a'), Some('𝔞'));
        assert_eq!(map_fraktur('z'), Some('𝔷'));
    }
}
