#![forbid(unsafe_code)]

//! Lossless CST formatter for KOR sources.
//!
//! The formatter never reinterprets tokens: it only inserts whitespace and
//! line breaks between the tokens of the lossless syntax tree. Comments and
//! literals therefore survive byte-for-byte, and a second pass is a no-op.

use std::collections::{BTreeMap, BTreeSet};

use kor_base::FileId;
use kor_diag::DiagnosticBag;
use kor_parser::parse;
use kor_syntax::{KorNode, SyntaxKind, SyntaxToken};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormatOptions {
    pub indent_width: usize,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self { indent_width: 4 }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FormatError {
    SyntaxErrors { count: usize },
}

#[derive(Debug, Copy, Clone, PartialEq, Eq)]
enum Brace {
    Multiline,
    Inline,
    Empty,
}

#[derive(Debug, Default)]
struct Writer {
    lines: Vec<String>,
    current: String,
    indent: usize,
    indent_width: usize,
}

impl Writer {
    fn new(indent_width: usize) -> Self {
        Self {
            lines: Vec::new(),
            current: String::new(),
            indent: 0,
            indent_width,
        }
    }

    fn at_line_start(&self) -> bool {
        self.current.trim().is_empty()
    }

    fn current_col(&self) -> usize {
        if self.current.is_empty() {
            self.indent.saturating_mul(self.indent_width)
        } else {
            self.current.chars().count()
        }
    }

    fn ensure_indent(&mut self) {
        if self.current.is_empty() {
            let width = self.indent.saturating_mul(self.indent_width);
            self.current.push_str(&" ".repeat(width));
        }
    }

    fn trim_space(&mut self) {
        if self.current.ends_with(' ') {
            self.current.pop();
        }
    }

    fn write(&mut self, text: &str) {
        self.ensure_indent();
        self.current.push_str(text);
    }

    fn space(&mut self) {
        if !self.current.is_empty() && !self.current.ends_with(' ') {
            self.current.push(' ');
        }
    }

    fn newline(&mut self) {
        if self.current.trim().is_empty() {
            self.current.clear();
            return;
        }
        self.lines.push(self.current.trim_end().to_string());
        self.current.clear();
    }

    fn blank_line(&mut self) {
        self.newline();
        if self.lines.last().is_some_and(|line| !line.is_empty()) {
            self.lines.push(String::new());
        }
    }

    fn finish(mut self) -> String {
        self.newline();
        while self.lines.first().is_some_and(String::is_empty) {
            self.lines.remove(0);
        }
        let mut collapsed = Vec::with_capacity(self.lines.len());
        for line in self.lines {
            if line.is_empty() && collapsed.last().is_some_and(String::is_empty) {
                continue;
            }
            collapsed.push(line);
        }
        while collapsed.last().is_some_and(String::is_empty) {
            collapsed.pop();
        }
        let mut output = collapsed.join("\n");
        output.push('\n');
        output
    }
}

pub fn format_source(source: &str, opts: &FormatOptions) -> Result<String, FormatError> {
    let mut diagnostics = DiagnosticBag::default();
    let root = parse(source, FileId(0), &mut diagnostics);
    if !diagnostics.items().is_empty() {
        return Err(FormatError::SyntaxErrors {
            count: diagnostics.items().len(),
        });
    }
    Ok(Formatter::new(source, opts, root).format())
}

struct Formatter<'a> {
    source: &'a str,
    root: KorNode,
    out: Writer,
    braces: Vec<Brace>,
    parens: Vec<Brace>,
    brackets: Vec<Brace>,
    top_starts: BTreeMap<u32, SyntaxKind>,
    member_starts: BTreeSet<u32>,
    attr_follow_starts: BTreeSet<u32>,
    previous_top: Option<SyntaxKind>,
    prev_kind: Option<SyntaxKind>,
    last_comment_attached: bool,
}

impl<'a> Formatter<'a> {
    fn new(source: &'a str, opts: &FormatOptions, root: KorNode) -> Self {
        let mut top_starts = BTreeMap::new();
        for child in root.children() {
            top_starts.insert(node_start(&child), child.kind());
        }
        let mut attr_follow_starts = BTreeSet::new();
        for node in root.descendants() {
            if node.kind() != SyntaxKind::Attr {
                continue;
            }
            let mut next = node.last_token().and_then(|token| token.next_token());
            while let Some(candidate) = next {
                if candidate.kind() != SyntaxKind::Whitespace {
                    attr_follow_starts.insert(candidate.text_range().start().into());
                    break;
                }
                next = candidate.next_token();
            }
        }
        let mut member_starts = BTreeSet::new();
        for node in root.descendants() {
            let Some(parent) = node.parent() else {
                continue;
            };
            let is_member = match parent.kind() {
                SyntaxKind::Block => true,
                SyntaxKind::StructDecl | SyntaxKind::ClassDecl => {
                    matches!(node.kind(), SyntaxKind::FieldDecl | SyntaxKind::FuncDecl)
                }
                SyntaxKind::InterfaceDecl => matches!(
                    node.kind(),
                    SyntaxKind::InterfaceMethod | SyntaxKind::FuncDecl
                ),
                SyntaxKind::EnumDecl => node.kind() == SyntaxKind::EnumVariant,
                SyntaxKind::UnionDecl => node.kind() == SyntaxKind::FieldDecl,
                SyntaxKind::SwitchExpr => node.kind() == SyntaxKind::SwitchArm,
                _ => false,
            };
            if is_member {
                member_starts.insert(node_start(&node));
            }
        }
        Self {
            source,
            root,
            out: Writer::new(opts.indent_width),
            braces: Vec::new(),
            parens: Vec::new(),
            brackets: Vec::new(),
            top_starts,
            member_starts,
            attr_follow_starts,
            previous_top: None,
            prev_kind: None,
            last_comment_attached: false,
        }
    }

    fn format(mut self) -> String {
        let tokens = self
            .root
            .descendants_with_tokens()
            .filter_map(|element| element.into_token())
            .collect::<Vec<_>>();
        let _ = self.source;
        for (index, token) in tokens.iter().enumerate() {
            let kind = token.kind();
            if kind == SyntaxKind::Whitespace || kind == SyntaxKind::Eof {
                continue;
            }
            let start = token.text_range().start().into();
            if self.attr_follow_starts.contains(&start) && !self.out.at_line_start() {
                self.out.newline();
            }
            if let Some(top) = self.top_starts.get(&start).copied() {
                self.begin_top_level(top);
            } else if self.member_starts.contains(&start) && !self.out.at_line_start() {
                self.out.newline();
            }
            match kind {
                SyntaxKind::LineComment | SyntaxKind::DocComment | SyntaxKind::BlockComment => {
                    self.comment(token);
                    continue;
                }
                SyntaxKind::LBrace => {
                    self.open_brace(token);
                    self.prev_kind = Some(kind);
                    continue;
                }
                SyntaxKind::RBrace => {
                    self.close_brace(token, next_significant(&tokens, index));
                    self.prev_kind = Some(kind);
                    continue;
                }
                SyntaxKind::LParen => {
                    self.open_paren(token);
                    self.prev_kind = Some(kind);
                    continue;
                }
                SyntaxKind::RParen => {
                    self.close_paren();
                    self.prev_kind = Some(kind);
                    continue;
                }
                SyntaxKind::LBracket => {
                    self.open_bracket(token);
                    self.prev_kind = Some(kind);
                    continue;
                }
                SyntaxKind::RBracket => {
                    self.close_bracket();
                    self.prev_kind = Some(kind);
                    continue;
                }
                SyntaxKind::Comma => {
                    self.write_token(token);
                    if self.comma_is_inline(token) {
                        self.out.space();
                    } else {
                        self.out.newline();
                    }
                    self.prev_kind = Some(kind);
                    continue;
                }
                SyntaxKind::Semicolon => {
                    self.write_token(token);
                    if token
                        .parent_ancestors()
                        .any(|node| node.kind() == SyntaxKind::ArrayLitExpr)
                    {
                        self.out.space();
                    } else {
                        self.out.newline();
                    }
                    self.prev_kind = Some(kind);
                    continue;
                }
                _ => {}
            }
            self.write_token(token);
            self.prev_kind = Some(kind);
        }
        self.out.finish()
    }

    fn begin_top_level(&mut self, top: SyntaxKind) {
        if !self.out.at_line_start() {
            self.out.newline();
        }
        if let Some(previous) = self.previous_top {
            let adjacent_imports =
                previous == SyntaxKind::ImportDecl && top == SyntaxKind::ImportDecl;
            if !adjacent_imports && !self.last_comment_attached {
                self.out.blank_line();
            }
        }
        self.previous_top = Some(top);
        self.last_comment_attached = false;
    }

    fn comment(&mut self, token: &SyntaxToken<kor_syntax::KorLanguage>) {
        let standalone = self.out.at_line_start();
        if standalone && self.braces.is_empty() && !self.last_comment_attached {
            self.out.blank_line();
        }
        if !standalone {
            self.out.space();
        }
        if token.kind() == SyntaxKind::BlockComment && token.text().contains('\n') {
            let mut parts = token.text().split('\n');
            if let Some(first) = parts.next() {
                self.out.write(first);
            }
            for part in parts {
                self.out.newline();
                self.out.write(part.trim_end_matches('\r'));
            }
            self.out.newline();
        } else {
            self.out.write(token.text());
            self.out.newline();
        }
        self.last_comment_attached = standalone;
        self.prev_kind = Some(token.kind());
    }

    fn write_token(&mut self, token: &SyntaxToken<kor_syntax::KorLanguage>) {
        let kind = token.kind();
        if !self.out.at_line_start() && self.space_before(kind, token) {
            self.out.space();
        }
        if kind == SyntaxKind::LBrace {
            return;
        }
        if matches!(kind, SyntaxKind::RParen | SyntaxKind::RBracket)
            || (kind == SyntaxKind::Gt && is_type_argument(token))
        {
            self.out.trim_space();
        }
        self.out.write(token.text());
    }

    fn space_before(&self, kind: SyntaxKind, token: &SyntaxToken<kor_syntax::KorLanguage>) -> bool {
        let Some(previous) = self.prev_kind else {
            return false;
        };
        if matches!(
            kind,
            SyntaxKind::RParen
                | SyntaxKind::RBracket
                | SyntaxKind::Comma
                | SyntaxKind::Semicolon
                | SyntaxKind::Colon
                | SyntaxKind::Question
                | SyntaxKind::Dot
                | SyntaxKind::DotStar
                | SyntaxKind::DotDot
                | SyntaxKind::DotDotEq
        ) {
            return false;
        }
        if matches!(
            previous,
            SyntaxKind::LParen
                | SyntaxKind::LBracket
                | SyntaxKind::Dot
                | SyntaxKind::DotStar
                | SyntaxKind::At
                | SyntaxKind::DotDot
                | SyntaxKind::DotDotEq
        ) {
            return false;
        }
        if kind == SyntaxKind::Lt && is_type_argument(token) {
            return false;
        }
        if kind == SyntaxKind::Gt && is_type_argument(token) {
            return false;
        }
        if kind == SyntaxKind::Star && in_kind(token, SyntaxKind::PtrSuffix) {
            return false;
        }
        if matches!(
            kind,
            SyntaxKind::Bang | SyntaxKind::Tilde | SyntaxKind::Minus
        ) && (in_kind(token, SyntaxKind::PrefixExpr) || in_kind(token, SyntaxKind::PatternBound))
        {
            return !matches!(
                previous,
                SyntaxKind::LParen
                    | SyntaxKind::LBracket
                    | SyntaxKind::Comma
                    | SyntaxKind::Bang
                    | SyntaxKind::Tilde
                    | SyntaxKind::Minus
            );
        }
        if kind == SyntaxKind::Caret && in_kind(token, SyntaxKind::UnitExpr) {
            return false;
        }
        if previous == SyntaxKind::Caret && in_kind(token, SyntaxKind::UnitExpr) {
            return false;
        }
        if previous == SyntaxKind::Minus
            && in_kind(token, SyntaxKind::UnitFactor)
            && in_kind(token, SyntaxKind::UnitExpr)
        {
            return false;
        }
        if previous == SyntaxKind::Lt && is_type_argument(token) {
            return false;
        }
        if previous == SyntaxKind::Bang && in_kind(token, SyntaxKind::EffectClause) {
            return true;
        }
        if matches!(
            previous,
            SyntaxKind::Bang | SyntaxKind::Tilde | SyntaxKind::Minus
        ) && (in_kind(token, SyntaxKind::PrefixExpr) || in_kind(token, SyntaxKind::PatternBound))
        {
            return false;
        }
        if kind == SyntaxKind::LParen
            && matches!(
                previous,
                SyntaxKind::Ident
                    | SyntaxKind::Assert
                    | SyntaxKind::RParen
                    | SyntaxKind::RBracket
                    | SyntaxKind::Gt
                    | SyntaxKind::Question
                    | SyntaxKind::At
            )
        {
            return false;
        }
        if kind == SyntaxKind::LBracket
            && matches!(
                previous,
                SyntaxKind::Ident
                    | SyntaxKind::RParen
                    | SyntaxKind::RBracket
                    | SyntaxKind::Gt
                    | SyntaxKind::Question
                    | SyntaxKind::Star
            )
        {
            return false;
        }
        true
    }

    fn open_brace(&mut self, token: &SyntaxToken<kor_syntax::KorLanguage>) {
        let parent = token.parent().map(|node| node.kind());
        let col_before = self.out.current_col();
        let inline = match parent {
            Some(SyntaxKind::StructLitExpr) => struct_lit_fits_inline(token, col_before),
            Some(SyntaxKind::ImportList) => import_list_fits_inline(token),
            _ => false,
        };
        if !self.out.at_line_start() {
            self.out.space();
        }
        self.out.write("{");
        let next = next_code_token(token);
        let empty = next.is_some_and(|next| next.kind() == SyntaxKind::RBrace);
        if empty {
            self.braces.push(Brace::Empty);
        } else if inline {
            self.out.space();
            self.braces.push(Brace::Inline);
        } else {
            self.out.newline();
            self.out.indent += 1;
            self.braces.push(Brace::Multiline);
        }
    }

    fn close_brace(
        &mut self,
        token: &SyntaxToken<kor_syntax::KorLanguage>,
        next: Option<SyntaxKind>,
    ) {
        match self.braces.pop().unwrap_or(Brace::Multiline) {
            Brace::Empty => {
                self.out.write("}");
            }
            Brace::Inline => {
                if !self.out.current.ends_with(' ') {
                    self.out.space();
                }
                self.out.write("}");
            }
            Brace::Multiline => {
                if !self.out.at_line_start() {
                    self.out.newline();
                }
                self.out.indent = self.out.indent.saturating_sub(1);
                self.out.write("}");
                if matches!(next, Some(SyntaxKind::Else | SyntaxKind::Catch)) {
                    self.out.space();
                } else if !matches!(
                    next,
                    Some(
                        SyntaxKind::Comma
                            | SyntaxKind::Semicolon
                            | SyntaxKind::RParen
                            | SyntaxKind::RBracket
                            | SyntaxKind::Dot
                            | SyntaxKind::Question
                    )
                ) {
                    self.out.newline();
                }
            }
        }
        let _ = token;
    }

    fn open_paren(&mut self, token: &SyntaxToken<kor_syntax::KorLanguage>) {
        if !self.out.at_line_start() && self.space_before(SyntaxKind::LParen, token) {
            self.out.space();
        }
        let col = self.out.current_col();
        self.out.write("(");
        let parent = token.parent().map(|node| node.kind());
        let next = next_code_token(token);
        let empty = next.is_some_and(|next| next.kind() == SyntaxKind::RParen);
        if empty {
            self.parens.push(Brace::Empty);
            return;
        }
        let inline = match parent {
            Some(SyntaxKind::ArgList) => arg_list_fits_inline(token, col),
            Some(SyntaxKind::ParamList) => paren_list_fits_inline(token, col),
            _ => true,
        };
        if inline {
            self.parens.push(Brace::Inline);
        } else {
            self.out.newline();
            self.out.indent += 1;
            self.parens.push(Brace::Multiline);
        }
    }

    fn close_paren(&mut self) {
        match self.parens.pop().unwrap_or(Brace::Inline) {
            Brace::Empty | Brace::Inline => {
                self.out.trim_space();
                self.out.write(")");
            }
            Brace::Multiline => {
                if !self.out.at_line_start() {
                    self.out.newline();
                }
                self.out.indent = self.out.indent.saturating_sub(1);
                self.out.write(")");
            }
        }
    }

    fn open_bracket(&mut self, token: &SyntaxToken<kor_syntax::KorLanguage>) {
        if !self.out.at_line_start() && self.space_before(SyntaxKind::LBracket, token) {
            self.out.space();
        }
        let col = self.out.current_col();
        self.out.write("[");
        let parent = token.parent().map(|node| node.kind());
        let next = next_code_token(token);
        let empty = next.is_some_and(|next| next.kind() == SyntaxKind::RBracket);
        if empty {
            self.brackets.push(Brace::Empty);
            return;
        }
        let inline = match parent {
            Some(SyntaxKind::ArrayLitExpr) => array_lit_fits_inline(token, col),
            _ => true,
        };
        if inline {
            self.brackets.push(Brace::Inline);
        } else {
            self.out.newline();
            self.out.indent += 1;
            self.brackets.push(Brace::Multiline);
        }
    }

    fn close_bracket(&mut self) {
        match self.brackets.pop().unwrap_or(Brace::Inline) {
            Brace::Empty | Brace::Inline => {
                self.out.trim_space();
                self.out.write("]");
            }
            Brace::Multiline => {
                if !self.out.at_line_start() {
                    self.out.newline();
                }
                self.out.indent = self.out.indent.saturating_sub(1);
                self.out.write("]");
            }
        }
    }

    fn comma_is_inline(&self, token: &SyntaxToken<kor_syntax::KorLanguage>) -> bool {
        match token.parent().map(|node| node.kind()) {
            Some(SyntaxKind::ImportList | SyntaxKind::StructLitExpr) => {
                matches!(self.braces.last(), Some(Brace::Inline))
            }
            Some(SyntaxKind::ArgList | SyntaxKind::ParamList) => {
                matches!(self.parens.last(), Some(Brace::Inline))
            }
            Some(SyntaxKind::ArrayLitExpr) => {
                matches!(self.brackets.last(), Some(Brace::Inline))
            }
            Some(
                SyntaxKind::TypeArgList
                | SyntaxKind::GenericParamList
                | SyntaxKind::VariantPayload
                | SyntaxKind::AttrArgs,
            ) => true,
            _ => false,
        }
    }
}

fn node_start(node: &kor_syntax::KorNode) -> u32 {
    node.text_range().start().into()
}

const IMPORT_INLINE_LIMIT: usize = 90;
const LINE_WIDTH_LIMIT: usize = 90;

fn struct_lit_fits_inline(
    lbrace: &SyntaxToken<kor_syntax::KorLanguage>,
    col_before_lbrace: usize,
) -> bool {
    let Some(struct_lit) = lbrace.parent() else {
        return true;
    };
    let mut width = col_before_lbrace + 1;
    let mut started = false;
    let mut prev_was_code = false;
    for tok in struct_lit
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
    {
        if !started {
            if tok.text_range() == lbrace.text_range() {
                started = true;
            } else {
                continue;
            }
        }
        match tok.kind() {
            SyntaxKind::Whitespace | SyntaxKind::Eof => continue,
            SyntaxKind::LineComment | SyntaxKind::DocComment | SyntaxKind::BlockComment => {
                return false;
            }
            _ => {}
        }
        if prev_was_code {
            width += 1;
        }
        width += tok.text().chars().count();
        if width > LINE_WIDTH_LIMIT {
            return false;
        }
        prev_was_code = true;
    }
    true
}

fn has_direct_token(node: &KorNode, kind: SyntaxKind) -> bool {
    node.children_with_tokens()
        .filter_map(|element| element.into_token())
        .any(|tok| tok.kind() == kind)
}

fn node_fits_inline_from_col(node: &KorNode, start_col: usize) -> bool {
    let mut width = start_col;
    let mut prev_was_code = false;
    for tok in node
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
    {
        match tok.kind() {
            SyntaxKind::Whitespace | SyntaxKind::Eof => continue,
            SyntaxKind::LineComment | SyntaxKind::DocComment | SyntaxKind::BlockComment => {
                return false;
            }
            _ => {}
        }
        if prev_was_code {
            width += 1;
        }
        width += tok.text().chars().count();
        if width > LINE_WIDTH_LIMIT {
            return false;
        }
        prev_was_code = true;
    }
    true
}

fn arg_list_fits_inline(
    lparen: &SyntaxToken<kor_syntax::KorLanguage>,
    col_at_lparen: usize,
) -> bool {
    let Some(arg_list) = lparen.parent() else {
        return true;
    };
    if !has_direct_token(&arg_list, SyntaxKind::Comma) {
        return !arg_list
            .descendants_with_tokens()
            .filter_map(|element| element.into_token())
            .any(|tok| {
                matches!(
                    tok.kind(),
                    SyntaxKind::LineComment | SyntaxKind::DocComment | SyntaxKind::BlockComment
                )
            });
    }
    node_fits_inline_from_col(&arg_list, col_at_lparen)
}

fn paren_list_fits_inline(
    lparen: &SyntaxToken<kor_syntax::KorLanguage>,
    col_at_lparen: usize,
) -> bool {
    let Some(list) = lparen.parent() else {
        return true;
    };
    node_fits_inline_from_col(&list, col_at_lparen)
}

fn array_lit_fits_inline(
    lbracket: &SyntaxToken<kor_syntax::KorLanguage>,
    col_at_lbracket: usize,
) -> bool {
    let Some(array_lit) = lbracket.parent() else {
        return true;
    };
    if has_direct_token(&array_lit, SyntaxKind::Semicolon) {
        return !array_lit
            .descendants_with_tokens()
            .filter_map(|element| element.into_token())
            .any(|tok| {
                matches!(
                    tok.kind(),
                    SyntaxKind::LineComment | SyntaxKind::DocComment | SyntaxKind::BlockComment
                )
            });
    }
    node_fits_inline_from_col(&array_lit, col_at_lbracket)
}

fn import_list_fits_inline(lbrace: &SyntaxToken<kor_syntax::KorLanguage>) -> bool {
    let Some(import_list) = lbrace.parent() else {
        return true;
    };
    let target = import_list
        .parent()
        .filter(|parent| parent.kind() == SyntaxKind::ImportDecl)
        .unwrap_or(import_list);
    let mut width = 0usize;
    let mut prev_was_code = false;
    for tok in target
        .descendants_with_tokens()
        .filter_map(|element| element.into_token())
    {
        match tok.kind() {
            SyntaxKind::Whitespace | SyntaxKind::Eof => continue,
            SyntaxKind::LineComment | SyntaxKind::DocComment | SyntaxKind::BlockComment => {
                return false;
            }
            _ => {}
        }
        if prev_was_code {
            width += 1;
        }
        width += tok.text().len();
        if width > IMPORT_INLINE_LIMIT {
            return false;
        }
        prev_was_code = true;
    }
    true
}

fn in_kind(token: &SyntaxToken<kor_syntax::KorLanguage>, kind: SyntaxKind) -> bool {
    token.parent_ancestors().any(|node| node.kind() == kind)
}

fn is_type_argument(token: &SyntaxToken<kor_syntax::KorLanguage>) -> bool {
    token.parent_ancestors().any(|node| {
        matches!(
            node.kind(),
            SyntaxKind::TypeArgList | SyntaxKind::GenericParamList
        )
    })
}

fn next_significant(
    tokens: &[SyntaxToken<kor_syntax::KorLanguage>],
    index: usize,
) -> Option<SyntaxKind> {
    tokens[index + 1..]
        .iter()
        .find(|token| token.kind() != SyntaxKind::Whitespace)
        .map(SyntaxToken::kind)
}

fn next_code_token(
    token: &SyntaxToken<kor_syntax::KorLanguage>,
) -> Option<SyntaxToken<kor_syntax::KorLanguage>> {
    let mut next = token.next_token();
    while let Some(candidate) = next {
        if candidate.kind() != SyntaxKind::Whitespace {
            return Some(candidate);
        }
        next = candidate.next_token();
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{FormatOptions, format_source};

    fn formatted(source: &str) -> Option<String> {
        format_source(source, &FormatOptions::default()).ok()
    }

    #[test]
    fn unary_bang_in_a_condition_is_formattable_and_keeps_zero_space() {
        let source = "func f(x: bool, arr: bool[], n: i32) {\nif !x{\nreturn\n}\nlet y=!!x\nlet z=!arr[n]\nwhile !y{break}\n}\n";
        let output = formatted(source);
        assert!(output.is_some(), "formatter must accept unary `!` forms");
        let text = output.unwrap_or_default();
        assert!(text.contains("if !x {"), "{text}");
        assert!(text.contains("let y = !!x"), "{text}");
        assert!(text.contains("let z = !arr[n]"), "{text}");
        assert!(text.contains("while !y {"), "{text}");
        assert!(!text.contains("! x"), "{text}");
        assert_eq!(
            formatted(&text).unwrap_or_default(),
            text,
            "second pass must be a no-op"
        );
    }

    #[test]
    fn unary_bang_and_effect_clause_keep_their_spaces() {
        let source = "export func f(flag: bool): bool uses { Alloc.Heap } {\nconst b = !flag\nreturn !b\n}\n";
        let text = formatted(source).unwrap_or_default();
        assert!(
            !text.is_empty(),
            "signature with an effect clause must format"
        );
        assert!(text.contains("): bool uses {\n    Alloc.Heap\n}"), "{text}");
        assert!(text.contains("const b = !flag"), "{text}");
        assert!(text.contains("return !b"), "{text}");
    }

    #[test]
    fn long_import_lists_wrap_across_lines_while_short_ones_stay_inline() {
        let source = "import std.str { Str, cmpBytes }\nimport kir.expr { EVal, LCtx, NO_ITEM, NO_SLOT, NO_TY, NO_VAL, allocSlotIdx, badE, bindFind, bindPush }\n";
        let text = formatted(source).unwrap_or_default();
        assert!(
            text.contains("import std.str { Str, cmpBytes }\n"),
            "{text}"
        );
        assert!(
            text.contains("import kir.expr {\n    EVal,\n    LCtx,\n"),
            "{text}"
        );
        assert_eq!(
            formatted(&text).unwrap_or_default(),
            text,
            "second pass must be a no-op"
        );
    }

    #[test]
    fn long_struct_literals_wrap_across_lines_while_short_ones_stay_inline() {
        let source = "func f() {\nlet small = Point { x: 1, y: 2 }\nlet big = SemaProgram { modules: List<ModMeta>.withCapacity(8), items: List<SemaItem>.withCapacity(32), imports: List<SemaImport>.withCapacity(8) }\n}\n";
        let text = formatted(source).unwrap_or_default();
        assert!(
            text.contains("let small = Point { x: 1, y: 2 }\n"),
            "{text}"
        );
        assert!(
            text.contains("let big = SemaProgram {\n        modules: List<ModMeta>.withCapacity(8),\n        items: List<SemaItem>.withCapacity(32),\n        imports: List<SemaImport>.withCapacity(8)\n    }\n"),
            "{text}"
        );
        assert_eq!(
            formatted(&text).unwrap_or_default(),
            text,
            "second pass must be a no-op"
        );
    }

    #[test]
    fn long_param_and_arg_lists_wrap_cleanly_and_keep_single_struct_arg_compact() {
        let source = "func lowerExpr(inout m: KirModule, inout c: LCtx, inout interner: Interner, inout pos: usize, minPrec: i32, want: u32, exprPos: bool): EVal uses { Alloc.Heap } {\nprog.items.push(SemaItem { modIdx: it.modIdx, kind: it.kind, vis: it.vis, nameSym: it.nameSym, ownerItemIdx: it.ownerItemIdx })\nemitCall(ctx, firstArg, secondArg, thirdArg, fourthArg, fifthArg, sixthArg, seventhArg)\nreturn shortCall(a, b)\n}\n";
        let text = formatted(source).unwrap_or_default();
        assert!(
            text.contains("func lowerExpr(\n    inout m: KirModule,\n    inout c: LCtx,"),
            "{text}"
        );
        assert!(text.contains("): EVal uses {\n    Alloc.Heap\n}"), "{text}");
        assert!(
            text.contains("    prog.items.push(SemaItem {\n        modIdx: it.modIdx,"),
            "{text}"
        );
        assert!(text.contains("    })\n"), "{text}");
        assert!(
            text.contains("    emitCall(\n        ctx,\n        firstArg,"),
            "{text}"
        );
        assert!(text.contains("    return shortCall(a, b)\n"), "{text}");
        assert_eq!(
            formatted(&text).unwrap_or_default(),
            text,
            "second pass must be a no-op"
        );
    }

    #[test]
    fn v024_productions_format_idempotently() {
        let source = "export sealed interface IRepr {\nfunc bits<N: u32>(): u32\n}\nexport union SsoRepr {\nsmall: u8[3]\nheap: u32\n}\nexport meta type CompactLen<Cap: u32> = u8 in 0..=127\nmeta assert(sizeOf<SsoRepr>() == 4)\nfunc init(byte: u8 in 0..=127): u8 where byte > 0 requires byte != 0 ensures true {\nreturn byte\n}\n";
        let text = formatted(source).unwrap_or_default();
        assert!(text.contains("export sealed interface IRepr {"), "{text}");
        assert!(text.contains("export union SsoRepr {"), "{text}");
        assert!(text.contains("    small: u8[3]"), "{text}");
        assert!(text.contains("    heap: u32"), "{text}");
        assert!(
            text.contains("export meta type CompactLen<Cap: u32> = u8 in 0..=127"),
            "{text}"
        );
        assert!(
            text.contains("meta assert(sizeOf<SsoRepr>() == 4)"),
            "{text}"
        );
        assert!(
            text.contains("func init(byte: u8 in 0..=127): u8 where byte > 0 requires byte != 0 ensures true {"),
            "{text}"
        );
        assert_eq!(
            formatted(&text).unwrap_or_default(),
            text,
            "second pass must be a no-op"
        );
    }
}
