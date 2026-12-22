//! Recursive-descent parser for the VEX text DSL.
//!
//! Parsing is deliberately strict: no implicit units, CSS properties, scripting, variables or
//! relative path commands. Unknown statements fail with a source span and an actionable hint.
//! The parser records id/channel spans so semantic validation reports source locations too.

use crate::dsl::lexer::{lex, Token, TokenKind};
use crate::error::{Diagnostic, ErrorCode, Span};
use crate::hir::{
    Animation, Channel, CircleGeometry, Color, Easing, EllipseGeometry, Fill, FillRule, FrameRate,
    Geometry, GroupNode, Keyframe, KeyframeValue, LineCap, LineJoin, Node, PathCommand,
    PathGeometry, RectGeometry, Scene, ShapeNode, Stroke, Track, Transform, HIR_VERSION,
};
use crate::limits::{MAX_DEPTH, MAX_SOURCE_BYTES};
use crate::validate::{validate_scene_with_spans, SourceSpans};
use std::collections::HashSet;

/// Parse VEX DSL source into a validated HIR scene.
///
/// Syntax errors return one diagnostic with an exact span. Once the syntax is valid, all
/// semantic validation diagnostics are returned together (up to the validator cap).
pub fn parse(source: &str) -> Result<Scene, Vec<Diagnostic>> {
    if source.len() > MAX_SOURCE_BYTES {
        return Err(vec![Diagnostic::new(
            ErrorCode::ValidateLimit,
            format!(
                "source is {} bytes; the v1 limit is {MAX_SOURCE_BYTES} bytes",
                source.len()
            ),
        )]);
    }
    let tokens = lex(source).map_err(|diagnostic| vec![diagnostic])?;
    let mut parser = Parser {
        tokens,
        pos: 0,
        depth: 0,
        spans: SourceSpans::default(),
        seen_ids: HashSet::new(),
        seen_animations: HashSet::new(),
    };
    let scene = parser
        .parse_scene()
        .map_err(|diagnostic| vec![diagnostic])?;
    let diagnostics = validate_scene_with_spans(&scene, Some(&parser.spans));
    if diagnostics.is_empty() {
        Ok(scene)
    } else {
        Err(diagnostics)
    }
}

struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    /// Number of groups that enclose the current node.
    depth: usize,
    spans: SourceSpans,
    seen_ids: HashSet<String>,
    seen_animations: HashSet<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CommonProperty {
    Translate,
    Scale,
    Rotate,
    Origin,
    Opacity,
}

fn common_property_name(name: &str) -> Option<CommonProperty> {
    match name {
        "translate" => Some(CommonProperty::Translate),
        "scale" => Some(CommonProperty::Scale),
        "rotate" => Some(CommonProperty::Rotate),
        "origin" => Some(CommonProperty::Origin),
        "opacity" => Some(CommonProperty::Opacity),
        _ => None,
    }
}

fn common_property_key(property: CommonProperty) -> &'static str {
    match property {
        CommonProperty::Translate => "translate",
        CommonProperty::Scale => "scale",
        CommonProperty::Rotate => "rotate",
        CommonProperty::Origin => "origin",
        CommonProperty::Opacity => "opacity",
    }
}

fn leading_space_hint(name: &str) -> Option<&'static str> {
    match name {
        "script" | "let" | "var" | "for" | "while" | "if" | "fn" | "import" | "export" => Some(
            "VEX v1 is declarative and has no scripting; use typed node and animate statements",
        ),
        "css" | "style" | "class" | "selector" => {
            Some("VEX v1 has no CSS engine; set typed attributes such as fill and stroke")
        }
        _ => None,
    }
}

impl Parser {
    fn current(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len().saturating_sub(1))]
    }

    fn bump(&mut self) -> Token {
        let token = self.current().clone();
        if self.pos < self.tokens.len() {
            self.pos += 1;
        }
        token
    }

    fn peek_is_eof(&self) -> bool {
        matches!(self.current().kind, TokenKind::Eof)
    }

    fn unexpected(&self, expected: &str) -> Diagnostic {
        let token = self.current();
        let code = if matches!(token.kind, TokenKind::Eof) {
            ErrorCode::ParseUnexpectedEof
        } else {
            ErrorCode::ParseUnexpectedToken
        };
        let mut diagnostic = Diagnostic::new(
            code,
            format!("unexpected {}; expected {expected}", token.kind.describe()),
        )
        .with_span(token.span);
        if let TokenKind::Ident(name) = &token.kind {
            if let Some(hint) = leading_space_hint(name) {
                diagnostic = diagnostic.with_hint(hint);
            } else if name == "arc" || name == "arc_to" {
                diagnostic =
                    diagnostic.with_hint("arcs are not part of VEX v1; use cubic path commands");
            } else if name == "animate" {
                diagnostic =
                    diagnostic.with_hint("animate blocks are only allowed at scene top level");
            }
        }
        diagnostic
    }

    fn expect_left_brace(&mut self) -> Result<Span, Diagnostic> {
        match self.current().kind {
            TokenKind::LeftBrace => Ok(self.bump().span),
            _ => Err(self.unexpected("'{'")),
        }
    }

    fn expect_right_brace(&mut self) -> Result<Span, Diagnostic> {
        match self.current().kind {
            TokenKind::RightBrace => Ok(self.bump().span),
            _ => Err(self.unexpected("'}'")),
        }
    }

    fn expect_semicolon(&mut self) -> Result<Span, Diagnostic> {
        match self.current().kind {
            TokenKind::Semicolon => Ok(self.bump().span),
            _ => Err(self.unexpected("';'")),
        }
    }

    fn expect_equals(&mut self) -> Result<Span, Diagnostic> {
        match self.current().kind {
            TokenKind::Equals => Ok(self.bump().span),
            _ => Err(self.unexpected("'='")),
        }
    }

    fn expect_ident_value(&mut self, role: &str) -> Result<(String, Span), Diagnostic> {
        match self.current().kind.clone() {
            TokenKind::Ident(value) => {
                let span = self.bump().span;
                Ok((value, span))
            }
            _ => Err(self.unexpected(role)),
        }
    }

    fn expect_keyword(&mut self, keyword: &str) -> Result<Span, Diagnostic> {
        match &self.current().kind {
            TokenKind::Ident(value) if value == keyword => Ok(self.bump().span),
            _ => Err(self.unexpected(&format!("keyword '{keyword}'"))),
        }
    }

    fn expect_number(&mut self) -> Result<f32, Diagnostic> {
        match self.current().kind {
            TokenKind::Number(value) => {
                let token = self.bump();
                let value = value as f32;
                if !value.is_finite() {
                    return Err(Diagnostic::new(
                        ErrorCode::ParseInvalidNumber,
                        "number is outside the 32-bit float range used by VEX geometry",
                    )
                    .with_span(token.span)
                    .with_hint("use a value between -3.4e38 and 3.4e38"));
                }
                Ok(if value == 0.0 { 0.0 } else { value })
            }
            _ => Err(self.unexpected("a number")),
        }
    }

    fn expect_u32(&mut self, role: &str) -> Result<u32, Diagnostic> {
        match self.current().kind {
            TokenKind::Number(value) => {
                let token = self.bump();
                if !value.is_finite()
                    || value.fract() != 0.0
                    || value < 0.0
                    || value > f64::from(u32::MAX)
                {
                    return Err(Diagnostic::new(
                        ErrorCode::ParseInvalidNumber,
                        format!("{role} must be an unsigned 32-bit integer"),
                    )
                    .with_span(token.span));
                }
                Ok(value as u32)
            }
            _ => Err(self.unexpected(role)),
        }
    }

    fn expect_color(&mut self) -> Result<Color, Diagnostic> {
        match self.current().kind {
            TokenKind::Color(color) => {
                self.bump();
                Ok(color)
            }
            _ => Err(self.unexpected("a colour such as #ff4d8d")),
        }
    }

    fn expect_ident(&mut self, role: &str) -> Result<(String, Span), Diagnostic> {
        match self.current().kind.clone() {
            TokenKind::Ident(value) => {
                let span = self.bump().span;
                Ok((value, span))
            }
            _ => Err(self.unexpected(role)),
        }
    }

    fn parse_scene(&mut self) -> Result<Scene, Diagnostic> {
        let scene_span = self.expect_keyword("scene")?;
        self.spans.scene = Some(scene_span);
        let (width, height) = match self.current().kind {
            TokenKind::Dimension(width, height) => {
                self.bump();
                (width, height)
            }
            _ => return Err(self.unexpected("a WIDTHxHEIGHT dimension such as 1920x1080")),
        };

        let mut fps = FrameRate::default();
        let mut duration_frames = 1u32;
        let mut seen_fps = false;
        let mut seen_frames = false;
        loop {
            match &self.current().kind {
                TokenKind::LeftBrace => break,
                TokenKind::Ident(name) if name == "fps" => {
                    let keyword = self.bump();
                    if seen_fps {
                        return Err(Diagnostic::new(
                            ErrorCode::ParseUnexpectedToken,
                            "duplicate 'fps' clause in scene header",
                        )
                        .with_span(keyword.span));
                    }
                    seen_fps = true;
                    let num = self.expect_u32("fps numerator")?;
                    let den = match self.current().kind {
                        TokenKind::Slash => {
                            self.bump();
                            self.expect_u32("fps denominator")?
                        }
                        _ => 1,
                    };
                    fps = FrameRate::new(num, den).normalized();
                }
                TokenKind::Ident(name) if name == "frames" => {
                    let keyword = self.bump();
                    if seen_frames {
                        return Err(Diagnostic::new(
                            ErrorCode::ParseUnexpectedToken,
                            "duplicate 'frames' clause in scene header",
                        )
                        .with_span(keyword.span));
                    }
                    seen_frames = true;
                    duration_frames = self.expect_u32("frame count")?;
                }
                TokenKind::Ident(name) => {
                    let hint = leading_space_hint(name);
                    let mut diagnostic = self.unexpected("'fps', 'frames' or '{'");
                    if let Some(hint) = hint {
                        diagnostic = diagnostic.with_hint(hint);
                    }
                    return Err(diagnostic);
                }
                _ => return Err(self.unexpected("'fps', 'frames' or '{'")),
            }
        }
        self.expect_left_brace()?;

        let mut background = Color::TRANSPARENT;
        let mut seen_background = false;
        let mut nodes = Vec::new();
        let mut animations = Vec::new();
        loop {
            match &self.current().kind {
                TokenKind::RightBrace => break,
                TokenKind::Eof => return Err(self.unexpected("'}' to close the scene")),
                TokenKind::Ident(name) => match name.as_str() {
                    "background" => {
                        let keyword = self.bump();
                        if seen_background {
                            return Err(Diagnostic::new(
                                ErrorCode::ValidateDuplicateProperty,
                                "duplicate 'background' statement",
                            )
                            .with_span(keyword.span)
                            .with_hint("declare the background once inside the scene block"));
                        }
                        seen_background = true;
                        background = self.expect_color()?;
                        self.expect_semicolon()?;
                    }
                    "group" | "rect" | "circle" | "ellipse" | "path" => {
                        nodes.push(self.parse_node()?);
                    }
                    "animate" => {
                        animations.push(self.parse_animation()?);
                    }
                    _ => return Err(self.unexpected("a node, 'background' or 'animate'")),
                },
                _ => return Err(self.unexpected("a node, 'background' or 'animate'")),
            }
        }
        self.expect_right_brace()?;
        if !self.peek_is_eof() {
            return Err(self.unexpected("end of file after the scene block"));
        }

        Ok(Scene {
            version: HIR_VERSION,
            width,
            height,
            fps,
            duration_frames,
            background,
            nodes,
            animations,
        })
    }

    fn parse_node(&mut self) -> Result<Node, Diagnostic> {
        let (kind, keyword_span) = self.expect_ident("a node kind")?;
        if !matches!(
            kind.as_str(),
            "group" | "rect" | "circle" | "ellipse" | "path"
        ) {
            let mut diagnostic = Diagnostic::new(
                ErrorCode::ParseUnexpectedToken,
                format!("unexpected node kind '{kind}'"),
            )
            .with_span(keyword_span);
            if let Some(hint) = leading_space_hint(&kind) {
                diagnostic = diagnostic.with_hint(hint);
            }
            return Err(diagnostic);
        }
        let (id, id_span) = self.expect_ident_value("a node id")?;
        // The validator checks this too, but only after the parser has recursed into every group.
        if self.depth > MAX_DEPTH {
            return Err(Diagnostic::new(
                ErrorCode::ValidateLimit,
                format!("group nesting exceeds the maximum depth of {MAX_DEPTH}"),
            )
            .with_span(id_span));
        }
        if !self.seen_ids.insert(id.clone()) {
            return Err(Diagnostic::new(
                ErrorCode::ValidateDuplicateId,
                format!("duplicate node id '{id}'"),
            )
            .with_span(id_span)
            .with_hint("every node id must be unique across the whole scene"));
        }
        self.spans.nodes.insert(id.clone(), id_span);
        self.expect_left_brace()?;

        let node = match kind.as_str() {
            "group" => {
                self.depth += 1;
                let group = self.parse_group_body(id, id_span)?;
                self.depth -= 1;
                Node::Group(group)
            }
            "rect" => Node::Shape(self.parse_rect_body(id, id_span)?),
            "circle" => Node::Shape(self.parse_circle_body(id, id_span)?),
            "ellipse" => Node::Shape(self.parse_ellipse_body(id, id_span)?),
            "path" => Node::Shape(self.parse_path_body(id, id_span)?),
            _ => {
                return Err(Diagnostic::new(
                    ErrorCode::ParseUnexpectedToken,
                    format!("unexpected node kind '{kind}'"),
                )
                .with_span(keyword_span));
            }
        };
        self.expect_right_brace()?;
        Ok(node)
    }

    fn check_property(
        &self,
        seen: &mut HashSet<&'static str>,
        name: &'static str,
        span: Span,
    ) -> Result<(), Diagnostic> {
        if !seen.insert(name) {
            Err(Diagnostic::new(
                ErrorCode::ValidateDuplicateProperty,
                format!("duplicate property '{name}'"),
            )
            .with_span(span)
            .with_hint("each property may appear only once in a node block"))
        } else {
            Ok(())
        }
    }

    /// Parse a shared transform/opacity property if `name` names one. Returns whether it consumed
    /// the current statement.
    fn parse_common_property(
        &mut self,
        name: &str,
        span: Span,
        seen: &mut HashSet<&'static str>,
        transform: &mut Transform,
        opacity: &mut f32,
    ) -> Result<bool, Diagnostic> {
        let Some(property) = common_property_name(name) else {
            return Ok(false);
        };
        self.check_property(seen, common_property_key(property), span)?;
        self.bump(); // property keyword
        match property {
            CommonProperty::Translate => {
                transform.translate_x = self.expect_number()?;
                transform.translate_y = self.expect_number()?;
            }
            CommonProperty::Scale => {
                transform.scale_x = self.expect_number()?;
                transform.scale_y = self.expect_number()?;
            }
            CommonProperty::Rotate => {
                transform.rotate = self.expect_number()?;
            }
            CommonProperty::Origin => {
                transform.origin_x = self.expect_number()?;
                transform.origin_y = self.expect_number()?;
            }
            CommonProperty::Opacity => {
                *opacity = self.expect_number()?;
            }
        }
        self.expect_semicolon()?;
        Ok(true)
    }

    fn parse_group_body(&mut self, id: String, _id_span: Span) -> Result<GroupNode, Diagnostic> {
        let mut transform = Transform::default();
        let mut opacity = 1.0;
        let mut seen = HashSet::new();
        let mut children = Vec::new();
        loop {
            match &self.current().kind {
                TokenKind::RightBrace => break,
                TokenKind::Eof => return Err(self.unexpected("'}' to close the group")),
                TokenKind::Ident(name) => {
                    let name = name.clone();
                    let span = self.current().span;
                    if matches!(
                        name.as_str(),
                        "group" | "rect" | "circle" | "ellipse" | "path"
                    ) {
                        children.push(self.parse_node()?);
                        continue;
                    }
                    if name == "animate" {
                        return Err(self
                            .unexpected("a child node, transform or opacity")
                            .with_hint("animate blocks are only allowed at scene top level"));
                    }
                    if self.parse_common_property(
                        &name,
                        span,
                        &mut seen,
                        &mut transform,
                        &mut opacity,
                    )? {
                        continue;
                    }
                    return Err(Diagnostic::new(
                        ErrorCode::ParseUnexpectedToken,
                        format!("unexpected statement '{name}' in group '{id}'"),
                    )
                    .with_span(span)
                    .with_hint(
                        "groups accept transform/opacity properties and child nodes; put fill/stroke geometry on a shape",
                    ));
                }
                _ => return Err(self.unexpected("a child node, transform or opacity")),
            }
        }
        Ok(GroupNode {
            id,
            transform,
            opacity,
            children,
        })
    }

    fn parse_fill_statement(&mut self, id: &str, id_span: Span) -> Result<Fill, Diagnostic> {
        let color = self.expect_color()?;
        let rule = match &self.current().kind {
            TokenKind::Ident(name) if name == "nonzero" => {
                self.bump();
                FillRule::NonZero
            }
            TokenKind::Ident(name) if name == "evenodd" => {
                self.bump();
                FillRule::EvenOdd
            }
            TokenKind::Ident(name) => {
                return Err(Diagnostic::new(
                    ErrorCode::ParseUnexpectedToken,
                    format!("unknown fill rule '{name}' in shape '{id}'"),
                )
                .with_span(self.current().span)
                .with_hint("expected 'nonzero' or 'evenodd'"));
            }
            _ => FillRule::NonZero,
        };
        self.expect_semicolon().map_err(|diagnostic| {
            diagnostic.with_hint("write 'fill #rrggbb nonzero;' or 'fill #rrggbb evenodd;'")
        })?;
        let _ = id_span;
        Ok(Fill { color, rule })
    }

    fn parse_stroke_statement(&mut self, id: &str) -> Result<Stroke, Diagnostic> {
        let color = self.expect_color()?;
        let mut width = None;
        let mut cap = LineCap::Butt;
        let mut join = LineJoin::Miter;
        let mut miter_limit = 4.0;
        let mut dash = Vec::new();
        let mut dash_offset = 0.0;
        let mut seen = HashSet::new();
        loop {
            match &self.current().kind {
                TokenKind::Semicolon => {
                    self.bump();
                    break;
                }
                TokenKind::Eof => return Err(self.unexpected("';' after stroke")),
                TokenKind::Ident(clause) => {
                    let clause = clause.clone();
                    let span = self.current().span;
                    if !seen.insert(stroke_clause_key(&clause)) {
                        return Err(Diagnostic::new(
                            ErrorCode::ValidateDuplicateProperty,
                            format!("duplicate stroke clause '{clause}'"),
                        )
                        .with_span(span));
                    }
                    self.bump();
                    match clause.as_str() {
                        "width" => width = Some(self.expect_number()?),
                        "cap" => {
                            let (value, span) = self.expect_ident("line cap")?;
                            cap = match value.as_str() {
                                "butt" => LineCap::Butt,
                                "round" => LineCap::Round,
                                "square" => LineCap::Square,
                                _ => {
                                    return Err(Diagnostic::new(
                                        ErrorCode::ParseUnexpectedToken,
                                        format!("unknown line cap '{value}'"),
                                    )
                                    .with_span(span)
                                    .with_hint("expected 'butt', 'round' or 'square'"));
                                }
                            };
                        }
                        "join" => {
                            let (value, span) = self.expect_ident("line join")?;
                            join = match value.as_str() {
                                "miter" => LineJoin::Miter,
                                "round" => LineJoin::Round,
                                "bevel" => LineJoin::Bevel,
                                _ => {
                                    return Err(Diagnostic::new(
                                        ErrorCode::ParseUnexpectedToken,
                                        format!("unknown line join '{value}'"),
                                    )
                                    .with_span(span)
                                    .with_hint("expected 'miter', 'round' or 'bevel'"));
                                }
                            };
                        }
                        "miter" => miter_limit = self.expect_number()?,
                        "dash" => {
                            if !matches!(self.current().kind, TokenKind::Number(_)) {
                                return Err(self.unexpected("one or more dash lengths"));
                            }
                            while matches!(self.current().kind, TokenKind::Number(_)) {
                                dash.push(self.expect_number()?);
                            }
                        }
                        "dash_offset" => dash_offset = self.expect_number()?,
                        _ => {
                            return Err(Diagnostic::new(
                                ErrorCode::ParseUnexpectedToken,
                                format!("unexpected stroke clause '{clause}' in shape '{id}'"),
                            )
                            .with_span(span)
                            .with_hint(
                                "stroke clauses are: width, cap, join, miter, dash, dash_offset",
                            ));
                        }
                    }
                }
                _ => return Err(self.unexpected("a stroke clause or ';'")),
            }
        }
        let width = width.ok_or_else(|| {
            Diagnostic::new(
                ErrorCode::ValidatePaint,
                format!("stroke in shape '{id}' is missing required clause 'width'"),
            )
            .with_hint("write 'stroke #ffffff width 8;'")
        })?;
        Ok(Stroke {
            color,
            width,
            cap,
            join,
            miter_limit,
            dash,
            dash_offset,
        })
    }

    fn parse_rect_body(&mut self, id: String, id_span: Span) -> Result<ShapeNode, Diagnostic> {
        let mut transform = Transform::default();
        let mut opacity = 1.0;
        let mut seen = HashSet::new();
        let mut x = 0.0;
        let mut y = 0.0;
        let mut width = None;
        let mut height = None;
        let mut corner_radii = [0.0f32; 4];
        let mut fill = None;
        let mut stroke = None;
        loop {
            match &self.current().kind {
                TokenKind::RightBrace => break,
                TokenKind::Eof => return Err(self.unexpected("'}' to close the rect")),
                TokenKind::Ident(name) => {
                    let name = name.clone();
                    let span = self.current().span;
                    if self.parse_common_property(
                        &name,
                        span,
                        &mut seen,
                        &mut transform,
                        &mut opacity,
                    )? {
                        continue;
                    }
                    match name.as_str() {
                        "x" | "y" | "width" | "height" | "radius" | "fill" | "stroke" => {
                            let key = rect_property_key(&name);
                            self.check_property(&mut seen, key, span)?;
                            self.bump();
                            match name.as_str() {
                                "x" => x = self.expect_number()?,
                                "y" => y = self.expect_number()?,
                                "width" => width = Some(self.expect_number()?),
                                "height" => height = Some(self.expect_number()?),
                                "radius" => {
                                    let first = self.expect_number()?;
                                    if matches!(self.current().kind, TokenKind::Number(_)) {
                                        let tr = self.expect_number()?;
                                        let br = self.expect_number()?;
                                        let bl = self.expect_number()?;
                                        corner_radii = [first, tr, br, bl];
                                    } else {
                                        corner_radii = [first; 4];
                                    }
                                    self.expect_semicolon()?;
                                }
                                "fill" => fill = Some(self.parse_fill_statement(&id, id_span)?),
                                "stroke" => stroke = Some(self.parse_stroke_statement(&id)?),
                                _ => return Err(self.unexpected("a rect property")),
                            }
                            if name != "radius" && name != "fill" && name != "stroke" {
                                self.expect_semicolon()?;
                            }
                        }
                        _ => {
                            return Err(Diagnostic::new(
                                ErrorCode::ParseUnexpectedToken,
                                format!("unexpected property '{name}' in rect '{id}'"),
                            )
                            .with_span(span)
                            .with_hint(
                                "rect properties are: x, y, width, height, radius, fill, stroke and transforms",
                            ));
                        }
                    }
                }
                _ => return Err(self.unexpected("a rect property or '}'")),
            }
        }
        let width = width.ok_or_else(|| missing_property("rect", &id, "width", id_span))?;
        let height = height.ok_or_else(|| missing_property("rect", &id, "height", id_span))?;
        Ok(ShapeNode {
            id,
            transform,
            opacity,
            geometry: Geometry::Rect(RectGeometry {
                x,
                y,
                width,
                height,
                corner_radii,
            }),
            fill,
            stroke,
        })
    }

    fn parse_circle_body(&mut self, id: String, id_span: Span) -> Result<ShapeNode, Diagnostic> {
        let mut transform = Transform::default();
        let mut opacity = 1.0;
        let mut seen = HashSet::new();
        let mut cx = 0.0;
        let mut cy = 0.0;
        let mut radius = None;
        let mut fill = None;
        let mut stroke = None;
        loop {
            match &self.current().kind {
                TokenKind::RightBrace => break,
                TokenKind::Eof => return Err(self.unexpected("'}' to close the circle")),
                TokenKind::Ident(name) => {
                    let name = name.clone();
                    let span = self.current().span;
                    if self.parse_common_property(
                        &name,
                        span,
                        &mut seen,
                        &mut transform,
                        &mut opacity,
                    )? {
                        continue;
                    }
                    match name.as_str() {
                        "center" | "radius" | "fill" | "stroke" => {
                            let key = circle_property_key(&name);
                            self.check_property(&mut seen, key, span)?;
                            self.bump();
                            match name.as_str() {
                                "center" => {
                                    cx = self.expect_number()?;
                                    cy = self.expect_number()?;
                                    self.expect_semicolon()?;
                                }
                                "radius" => {
                                    radius = Some(self.expect_number()?);
                                    self.expect_semicolon()?;
                                }
                                "fill" => fill = Some(self.parse_fill_statement(&id, id_span)?),
                                "stroke" => stroke = Some(self.parse_stroke_statement(&id)?),
                                _ => return Err(self.unexpected("a circle property")),
                            }
                        }
                        _ => {
                            return Err(Diagnostic::new(
                                ErrorCode::ParseUnexpectedToken,
                                format!("unexpected property '{name}' in circle '{id}'"),
                            )
                            .with_span(span)
                            .with_hint(
                                "circle properties are: center, radius, fill, stroke and transforms",
                            ));
                        }
                    }
                }
                _ => return Err(self.unexpected("a circle property or '}'")),
            }
        }
        let radius = radius.ok_or_else(|| missing_property("circle", &id, "radius", id_span))?;
        Ok(ShapeNode {
            id,
            transform,
            opacity,
            geometry: Geometry::Circle(CircleGeometry { cx, cy, radius }),
            fill,
            stroke,
        })
    }

    fn parse_ellipse_body(&mut self, id: String, id_span: Span) -> Result<ShapeNode, Diagnostic> {
        let mut transform = Transform::default();
        let mut opacity = 1.0;
        let mut seen = HashSet::new();
        let mut cx = 0.0;
        let mut cy = 0.0;
        let mut rx = None;
        let mut ry = None;
        let mut fill = None;
        let mut stroke = None;
        loop {
            match &self.current().kind {
                TokenKind::RightBrace => break,
                TokenKind::Eof => return Err(self.unexpected("'}' to close the ellipse")),
                TokenKind::Ident(name) => {
                    let name = name.clone();
                    let span = self.current().span;
                    if self.parse_common_property(
                        &name,
                        span,
                        &mut seen,
                        &mut transform,
                        &mut opacity,
                    )? {
                        continue;
                    }
                    match name.as_str() {
                        "center" | "rx" | "ry" | "fill" | "stroke" => {
                            let key = ellipse_property_key(&name);
                            self.check_property(&mut seen, key, span)?;
                            self.bump();
                            match name.as_str() {
                                "center" => {
                                    cx = self.expect_number()?;
                                    cy = self.expect_number()?;
                                    self.expect_semicolon()?;
                                }
                                "rx" => {
                                    rx = Some(self.expect_number()?);
                                    self.expect_semicolon()?;
                                }
                                "ry" => {
                                    ry = Some(self.expect_number()?);
                                    self.expect_semicolon()?;
                                }
                                "fill" => fill = Some(self.parse_fill_statement(&id, id_span)?),
                                "stroke" => stroke = Some(self.parse_stroke_statement(&id)?),
                                _ => return Err(self.unexpected("an ellipse property")),
                            }
                        }
                        _ => {
                            return Err(Diagnostic::new(
                                ErrorCode::ParseUnexpectedToken,
                                format!("unexpected property '{name}' in ellipse '{id}'"),
                            )
                            .with_span(span)
                            .with_hint(
                                "ellipse properties are: center, rx, ry, fill, stroke and transforms",
                            ));
                        }
                    }
                }
                _ => return Err(self.unexpected("an ellipse property or '}'")),
            }
        }
        let rx = rx.ok_or_else(|| missing_property("ellipse", &id, "rx", id_span))?;
        let ry = ry.ok_or_else(|| missing_property("ellipse", &id, "ry", id_span))?;
        Ok(ShapeNode {
            id,
            transform,
            opacity,
            geometry: Geometry::Ellipse(EllipseGeometry { cx, cy, rx, ry }),
            fill,
            stroke,
        })
    }

    fn parse_path_body(&mut self, id: String, id_span: Span) -> Result<ShapeNode, Diagnostic> {
        let mut transform = Transform::default();
        let mut opacity = 1.0;
        let mut seen = HashSet::new();
        let mut commands = Vec::new();
        let mut fill = None;
        let mut stroke = None;
        loop {
            match &self.current().kind {
                TokenKind::RightBrace => break,
                TokenKind::Eof => return Err(self.unexpected("'}' to close the path")),
                TokenKind::Ident(name) => {
                    let name = name.clone();
                    let span = self.current().span;
                    if self.parse_common_property(
                        &name,
                        span,
                        &mut seen,
                        &mut transform,
                        &mut opacity,
                    )? {
                        continue;
                    }
                    match name.as_str() {
                        "move" | "line" | "quad" | "cubic" | "close" => {
                            self.bump();
                            let command = match name.as_str() {
                                "move" => {
                                    let x = self.expect_number()?;
                                    let y = self.expect_number()?;
                                    PathCommand::Move { x, y }
                                }
                                "line" => {
                                    let x = self.expect_number()?;
                                    let y = self.expect_number()?;
                                    PathCommand::Line { x, y }
                                }
                                "quad" => {
                                    let cx = self.expect_number()?;
                                    let cy = self.expect_number()?;
                                    let x = self.expect_number()?;
                                    let y = self.expect_number()?;
                                    PathCommand::Quad { cx, cy, x, y }
                                }
                                "cubic" => {
                                    let c1x = self.expect_number()?;
                                    let c1y = self.expect_number()?;
                                    let c2x = self.expect_number()?;
                                    let c2y = self.expect_number()?;
                                    let x = self.expect_number()?;
                                    let y = self.expect_number()?;
                                    PathCommand::Cubic {
                                        c1x,
                                        c1y,
                                        c2x,
                                        c2y,
                                        x,
                                        y,
                                    }
                                }
                                "close" => PathCommand::Close,
                                _ => return Err(self.unexpected("a path command")),
                            };
                            self.expect_semicolon()?;
                            commands.push(command);
                        }
                        "fill" => {
                            self.check_property(&mut seen, "fill", span)?;
                            self.bump();
                            fill = Some(self.parse_fill_statement(&id, id_span)?);
                        }
                        "stroke" => {
                            self.check_property(&mut seen, "stroke", span)?;
                            self.bump();
                            stroke = Some(self.parse_stroke_statement(&id)?);
                        }
                        _ => {
                            let mut diagnostic = Diagnostic::new(
                                ErrorCode::ParseUnexpectedToken,
                                format!("unexpected property '{name}' in path '{id}'"),
                            )
                            .with_span(span)
                            .with_hint(
                                "path properties are: move, line, quad, cubic, close, fill, stroke and transforms",
                            );
                            if name == "d" {
                                diagnostic = diagnostic.with_hint(
                                    "VEX v1 paths use typed commands: move x y; line x y; quad cx cy x y; cubic c1x c1y c2x c2y x y; close;",
                                );
                            }
                            return Err(diagnostic);
                        }
                    }
                }
                _ => return Err(self.unexpected("a path command, property or '}'")),
            }
        }
        Ok(ShapeNode {
            id,
            transform,
            opacity,
            geometry: Geometry::Path(PathGeometry { commands }),
            fill,
            stroke,
        })
    }

    fn parse_animation(&mut self) -> Result<Animation, Diagnostic> {
        self.expect_keyword("animate")?;
        let (target, target_span) = self.expect_ident_value("a node id to animate")?;
        if !self.seen_animations.insert(target.clone()) {
            return Err(Diagnostic::new(
                ErrorCode::ValidateDuplicateTrack,
                format!("duplicate animate block for node '{target}'"),
            )
            .with_span(target_span)
            .with_hint("put all tracks for a node inside one animate block"));
        }
        self.spans.animations.insert(target.clone(), target_span);
        self.expect_left_brace()?;
        let mut tracks = Vec::new();
        let mut seen_channels = HashSet::new();
        loop {
            match &self.current().kind {
                TokenKind::RightBrace => break,
                TokenKind::Eof => return Err(self.unexpected("'}' to close animate")),
                TokenKind::Ident(_) => {
                    let (channel_name, channel_span) = self.expect_ident("an animation channel")?;
                    let Some(channel) = Channel::from_name(&channel_name) else {
                        return Err(Diagnostic::new(
                            ErrorCode::ParseUnexpectedToken,
                            format!("unknown animation channel '{channel_name}'"),
                        )
                        .with_span(channel_span)
                        .with_hint(
                            "channels are: opacity, translate_x, translate_y, scale_x, scale_y, rotate, fill_color, stroke_color, stroke_width",
                        ));
                    };
                    if !seen_channels.insert(channel) {
                        return Err(Diagnostic::new(
                            ErrorCode::ValidateDuplicateTrack,
                            format!("duplicate '{}' track for node '{target}'", channel.as_str()),
                        )
                        .with_span(channel_span)
                        .with_hint("combine all keyframes for a channel into one track"));
                    }
                    self.spans
                        .tracks
                        .insert((target.clone(), channel), channel_span);
                    self.expect_left_brace()?;
                    let mut keyframes = Vec::new();
                    loop {
                        match &self.current().kind {
                            TokenKind::RightBrace => {
                                self.bump();
                                break;
                            }
                            TokenKind::Eof => {
                                return Err(self.unexpected("'}' to close the channel block"));
                            }
                            TokenKind::Ident(name) if name == "keyframe" => {
                                self.bump();
                                let frame = self.expect_u32("keyframe frame")?;
                                self.expect_equals()?;
                                let value = if channel.is_color() {
                                    KeyframeValue::Color(self.expect_color()?)
                                } else {
                                    KeyframeValue::Scalar(self.expect_number()?)
                                };
                                let easing = match &self.current().kind {
                                    TokenKind::Ident(name) => {
                                        let Some(easing) = Easing::from_name(name) else {
                                            let diagnostic = Diagnostic::new(
                                                ErrorCode::ParseUnexpectedToken,
                                                format!("unknown easing '{name}'"),
                                            )
                                            .with_span(self.current().span)
                                            .with_hint(
                                                "easing is one of: linear, ease_in, ease_out, ease_in_out, hold",
                                            );
                                            return Err(diagnostic);
                                        };
                                        self.bump();
                                        easing
                                    }
                                    TokenKind::Semicolon => Easing::Linear,
                                    _ => return Err(self.unexpected("an easing name or ';'")),
                                };
                                self.expect_semicolon()?;
                                keyframes.push(Keyframe {
                                    frame,
                                    value,
                                    easing,
                                });
                            }
                            _ => {
                                return Err(self.unexpected("'keyframe' or '}'"));
                            }
                        }
                    }
                    tracks.push(Track { channel, keyframes });
                }
                _ => return Err(self.unexpected("a channel block or '}'")),
            }
        }
        self.expect_right_brace()?;
        Ok(Animation { target, tracks })
    }
}

fn rect_property_key(name: &str) -> &'static str {
    match name {
        "x" => "x",
        "y" => "y",
        "width" => "width",
        "height" => "height",
        "radius" => "radius",
        "fill" => "fill",
        "stroke" => "stroke",
        _ => "unknown",
    }
}

fn circle_property_key(name: &str) -> &'static str {
    match name {
        "center" => "center",
        "radius" => "radius",
        "fill" => "fill",
        "stroke" => "stroke",
        _ => "unknown",
    }
}

fn ellipse_property_key(name: &str) -> &'static str {
    match name {
        "center" => "center",
        "rx" => "rx",
        "ry" => "ry",
        "fill" => "fill",
        "stroke" => "stroke",
        _ => "unknown",
    }
}

fn stroke_clause_key(name: &str) -> &'static str {
    match name {
        "width" => "width",
        "cap" => "cap",
        "join" => "join",
        "miter" => "miter",
        "dash" => "dash",
        "dash_offset" => "dash_offset",
        _ => "unknown",
    }
}

fn missing_property(kind: &str, id: &str, property: &str, span: Span) -> Diagnostic {
    Diagnostic::new(
        ErrorCode::ValidateGeometry,
        format!("{kind} '{id}' is missing required property '{property}'"),
    )
    .with_span(span)
    .with_hint(format!(
        "add a '{property}' statement inside the {kind} block"
    ))
}
