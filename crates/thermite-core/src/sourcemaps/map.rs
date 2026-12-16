//! One bundle's source map, and looking a minified position up in it.
//!
//! Nothing here parses JavaScript. Both files come from whoever holds an API key, and a recursive
//! parser can be driven off the end of its stack by nesting, which aborts the whole process.

use serde::Deserialize;
use serde::de::IgnoredAny;
use sourcemap::{DecodedMap, SourceMap, Token};

/// Roughly how much memory one decoded map may take, and so one event's maps together. Maps are
/// compact: a name can be two bytes of JSON and a hundred in memory, so the size of the file alone
/// does not bound it.
pub const MAX_DECODED_BYTES: usize = 128 * 1024 * 1024;

/// How far back from the crash to look for the `function` keyword that declared the frame, in
/// mapped identifiers and in UTF-16 units of bundle read while checking them.
const MAX_TOKENS_BACK: usize = 2_000;
const MAX_UNITS_READ: usize = 200_000;

/// Lines of source kept on each side of the failing one, as the SDKs do where they can read files.
const CONTEXT_LINES: u32 = 5;
const MAX_LINE_CHARS: usize = 300;

/// A position in a minified bundle, as a stack frame reports it: both 1-based, the column in
/// UTF-16 units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

/// Where that position came from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Original {
    pub filename: String,
    pub line: u32,
    pub column: u32,
    pub context_line: Option<String>,
    pub pre_context: Vec<String>,
    pub post_context: Vec<String>,
    /// False for `node_modules` and bundler runtime code.
    pub in_app: bool,
}

pub struct Map {
    map: SourceMap,
    minified: Option<Minified>,
    /// Approximate memory held, for the cache's budget.
    pub weight: usize,
}

impl Map {
    /// Decodes an uploaded pair, refusing one that would expand out of proportion to its size.
    pub fn decode(map: &[u8], minified: Option<&[u8]>) -> Result<Self, String> {
        let weight = decoded_size(map)? + minified.map_or(0, |js| js.len() * 2);
        if weight > MAX_DECODED_BYTES {
            return Err("the map is too large to decode".into());
        }

        let map = match sourcemap::decode_slice(map).map_err(|e| e.to_string())? {
            DecodedMap::Regular(map) => map,
            DecodedMap::Index(index) => index.flatten().map_err(|e| e.to_string())?,
            DecodedMap::Hermes(_) => return Err(HERMES.into()),
        };

        Ok(Self {
            map,
            minified: minified.map(Minified::new),
            weight,
        })
    }

    pub fn original(&self, at: Position) -> Option<Original> {
        let (_, token) = self.token(at)?;
        let source = token.get_source().filter(|s| !s.is_empty())?;
        let line = token.get_src_line();

        let mut original = Original {
            filename: clean_path(source),
            line: line + 1,
            column: token.get_src_col() + 1,
            context_line: None,
            pre_context: Vec::new(),
            post_context: Vec::new(),
            in_app: !is_library(source),
        };

        if let Some(view) = self.map.get_source_view(token.get_src_id())
            && let Some(text) = view.get_line(line)
        {
            let around = |range: std::ops::Range<u32>| {
                range
                    .map_while(|n| view.get_line(n))
                    .map(|text| snip(text, 0))
                    .collect()
            };
            original.context_line = Some(snip(text, token.get_src_col() as usize));
            original.pre_context = around(line.saturating_sub(CONTEXT_LINES)..line);
            original.post_context = around(line + 1..line + 1 + CONTEXT_LINES);
        }

        Some(original)
    }

    /// The original name of the function `minified_name`, which was running at `at`.
    ///
    /// Maps record names for identifiers, not for scopes, so this walks back to a
    /// `function <minified_name>` whose body is still open at the position. Minifiers hand the same
    /// letter out again in every scope, so the nearest declaration alone is often a neighbour, and
    /// a wrong name is worse than a minified one.
    pub fn declared_name(&self, at: Position, minified_name: &str) -> Option<&str> {
        let minified = self.minified.as_ref()?;
        let (index, crash) = self.token(at)?;
        let crash = minified.offset(&crash)?;
        let mut budget = MAX_UNITS_READ;

        (index.saturating_sub(MAX_TOKENS_BACK)..=index)
            .rev()
            .filter_map(|i| self.map.get_token(i))
            .filter(|token| {
                minified.is_identifier(token, minified_name) && minified.is_declared_here(token)
            })
            .find(|token| {
                let Some(body) = minified
                    .offset(token)
                    .and_then(|start| minified.units.get(start..crash))
                else {
                    return false;
                };
                // Out of budget reads as "not enclosing", which leaves the name as it was sent.
                budget.checked_sub(body.len()).is_some_and(|left| {
                    budget = left;
                    is_still_open(body)
                })
            })?
            .get_name()
    }

    /// The original name at a call site, if what is called there is `minified_name`. Comparing the
    /// text is what keeps this honest: without it, a frame whose caller is a library's dispatch
    /// loop would be named after the dispatcher's variable.
    pub fn called_name(&self, call: Position, minified_name: &str) -> Option<&str> {
        let (_, token) = self.token(call)?;
        self.minified
            .as_ref()?
            .is_identifier(&token, minified_name)
            .then(|| token.get_name())?
    }

    /// The last token at or before the position, with its index. Only one on the same line: past
    /// the end of the map the previous line's last token says nothing about the position.
    fn token(&self, at: Position) -> Option<(usize, Token<'_>)> {
        let wanted = (at.line.checked_sub(1)?, at.column.checked_sub(1)?);

        let (mut low, mut high) = (0, self.map.get_token_count() as usize);
        while low < high {
            let middle = low + (high - low) / 2;
            if self.map.get_token(middle)?.get_dst() <= wanted {
                low = middle + 1;
            } else {
                high = middle;
            }
        }

        let index = low.checked_sub(1)?;
        let token = self.map.get_token(index)?;
        (token.get_dst_line() == wanted.0).then_some((index, token))
    }
}

// region:    --- Support

const HERMES: &str = "React Native (Metro/Hermes) source maps are not supported";

/// What decoding `map` would allocate, estimated without allocating it.
fn decoded_size(map: &[u8]) -> Result<usize, String> {
    #[derive(Deserialize)]
    struct Shape<'a> {
        #[serde(rename = "sourceRoot")]
        source_root: Option<String>,
        // `IgnoredAny` is zero-sized, so these count without storing.
        sources: Option<Vec<IgnoredAny>>,
        names: Option<Vec<IgnoredAny>>,
        #[serde(borrow)]
        mappings: Option<std::borrow::Cow<'a, str>>,
        #[serde(borrow)]
        sections: Option<Vec<Section<'a>>>,
        x_facebook_sources: Option<IgnoredAny>,
    }
    #[derive(Deserialize)]
    struct Section<'a> {
        #[serde(borrow)]
        map: Option<Box<Shape<'a>>>,
    }

    fn size(shape: &Shape<'_>) -> Result<usize, String> {
        if shape.x_facebook_sources.is_some() {
            return Err(HERMES.into());
        }
        // The decoder stores the root joined onto every source.
        let root = shape.source_root.as_ref().map_or(0, String::len);
        let sources = shape.sources.as_ref().map_or(0, Vec::len);
        let names = shape.names.as_ref().map_or(0, Vec::len);
        let segments = shape.mappings.as_ref().map_or(0, |m| {
            m.bytes().filter(|b| matches!(b, b',' | b';')).count() + 1
        });

        let mut total = sources
            .saturating_mul(root + 96)
            .saturating_add(names * 96)
            .saturating_add(segments * 32);
        for section in shape.sections.iter().flatten() {
            if let Some(map) = &section.map {
                total = total.saturating_add(size(map)?);
            }
        }
        Ok(total)
    }

    let shape: Shape<'_> =
        serde_json::from_slice(map).map_err(|e| format!("not a source map: {e}"))?;
    Ok(size(&shape)?.saturating_add(map.len()))
}

/// The bundle as UTF-16, which is what columns count in. A bundle is often one line of several
/// megabytes, so walking its characters to find a column would cost every frame the whole file.
struct Minified {
    units: Vec<u16>,
    lines: Vec<usize>,
}

impl Minified {
    fn new(js: &[u8]) -> Self {
        let units: Vec<u16> = String::from_utf8_lossy(js).encode_utf16().collect();
        let newlines = units.iter().enumerate().filter(|(_, u)| **u == NEWLINE);
        let lines = std::iter::once(0)
            .chain(newlines.map(|(i, _)| i + 1))
            .collect();
        Self { units, lines }
    }

    fn offset(&self, token: &Token<'_>) -> Option<usize> {
        self.lines
            .get(token.get_dst_line() as usize)?
            .checked_add(token.get_dst_col() as usize)
    }

    /// Whether the identifier starting at `token` is exactly `name`.
    fn is_identifier(&self, token: &Token<'_>, name: &str) -> bool {
        let Some(mut rest) = self.offset(token).and_then(|at| self.units.get(at..)) else {
            return false;
        };
        for unit in name.encode_utf16() {
            match rest.split_first() {
                Some((first, tail)) if *first == unit => rest = tail,
                _ => return false,
            }
        }
        !name.is_empty() && !rest.first().is_some_and(|unit| is_identifier_unit(*unit))
    }

    /// Whether the identifier at `token` follows the `function` keyword.
    fn is_declared_here(&self, token: &Token<'_>) -> bool {
        let Some(before) = self.offset(token).and_then(|at| self.units.get(..at)) else {
            return false;
        };
        // `function name` or, for a generator, `function*name` with optional spaces.
        let end = before
            .iter()
            .rposition(|u| !matches!(*u, SPACE | STAR))
            .map_or(0, |i| i + 1);
        let keyword: Vec<u16> = "function".encode_utf16().collect();
        end < before.len()
            && before[..end].ends_with(&keyword)
            && !before[..end - keyword.len()]
                .last()
                .is_some_and(|unit| is_identifier_unit(*unit))
    }
}

/// Whether the function whose declaration `code` starts with has not ended by the end of it.
///
/// Counts braces without reading strings or regular expressions, so an unbalanced brace in one of
/// those is miscounted. Function names are best effort; files and lines come from the map.
fn is_still_open(code: &[u16]) -> bool {
    let (mut braces, mut parens) = (0i32, 0i32);
    for unit in code {
        match u8::try_from(*unit) {
            Ok(b'(') => parens += 1,
            Ok(b')') => parens -= 1,
            Ok(b'{') => braces += 1,
            Ok(b'}') => {
                braces -= 1;
                // Inside parentheses it was a destructured parameter or a default value.
                if braces <= 0 && parens <= 0 {
                    return false;
                }
            }
            _ => {}
        }
    }
    true
}

const NEWLINE: u16 = b'\n' as u16;
const SPACE: u16 = b' ' as u16;
const STAR: u16 = b'*' as u16;

fn is_identifier_unit(unit: u16) -> bool {
    match u8::try_from(unit) {
        Ok(byte) if byte.is_ascii() => byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$'),
        _ => true,
    }
}

/// The path as it reads in the repository: bundlers write sources relative to the output folder or
/// under a URL scheme of their own. What is left of `../../src/app.ts` and `webpack://shop/./src/app.ts`
/// is `src/app.ts`, which links into the project's `repo_url` when the package is the repository root.
/// In a monorepo the folders above the package are not in the map, so nothing here can add them.
fn clean_path(source: &str) -> String {
    let mut path = source;
    for scheme in ["webpack://", "turbopack://"] {
        if let Some(rest) = path.strip_prefix(scheme) {
            // Up to the first slash is a namespace, not part of the path.
            path = rest.split_once('/').map_or(rest, |(_, path)| path);
            // Webpack appends a module hash as a query.
            path = path.split_once('?').map_or(path, |(path, _)| path);
            path = path.strip_prefix("[project]/").unwrap_or(path);
        }
    }
    loop {
        match path.strip_prefix("./").or_else(|| path.strip_prefix("../")) {
            Some(rest) => path = rest,
            None => return path.to_string(),
        }
    }
}

fn is_library(source: &str) -> bool {
    source.contains("node_modules/")
        || source.contains("/webpack/bootstrap")
        || source.contains("/webpack/runtime/")
}

/// The line, or the part of it around `column` when it is long: a source can itself be generated.
fn snip(line: &str, column: usize) -> String {
    let line = line.trim_end_matches(['\r', '\n']);
    if line.len() <= MAX_LINE_CHARS {
        return line.to_string();
    }
    let start = column.saturating_sub(MAX_LINE_CHARS / 3);
    line.chars().skip(start).take(MAX_LINE_CHARS).collect()
}

// endregion: --- Support

#[cfg(test)]
#[path = "map_tests.rs"]
mod tests;
