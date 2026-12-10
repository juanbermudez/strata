use std::{
    collections::{BTreeMap, VecDeque},
    fmt::Write,
    hash::{DefaultHasher, Hash, Hasher},
    ops::Range,
    sync::{Arc, OnceLock},
};
use tiny_skia::Pixmap;
use usvg::roxmltree::{Document, Node};

use super::{canvas::EMBEDDED_FONT_BYTES, rasterize_tree, svg_options};

/// Shared `usvg` font database preloaded with the embedded TrueType UI fonts
/// (`Chakra Petch` and `IBM Plex Mono`) so SVG `<text>` elements render deterministically.
pub(crate) fn embedded_svg_fontdb() -> Arc<usvg::fontdb::Database> {
    static FONTDB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();
    FONTDB
        .get_or_init(|| {
            let mut db = usvg::fontdb::Database::new();
            for bytes in EMBEDDED_FONT_BYTES {
                db.load_font_data(bytes.to_vec());
            }
            db.set_sans_serif_family("Chakra Petch");
            db.set_monospace_family("IBM Plex Mono");
            Arc::new(db)
        })
        .clone()
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SvgTransform {
    pub translation: [f32; 2],
    pub rotation_degrees: f32,
    pub pivot: [f32; 2],
}

#[derive(Clone, Debug, Default, PartialEq)]
struct Override {
    color: Option<[u8; 3]>,
    transform: Option<SvgTransform>,
    visible: Option<bool>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SchematicState(BTreeMap<String, Override>);

impl SchematicState {
    pub fn set_color(&mut self, part: impl Into<String>, color: [u8; 3]) {
        self.0.entry(part.into()).or_default().color = Some(color);
    }

    pub fn set_transform(
        &mut self,
        part: impl Into<String>,
        transform: SvgTransform,
    ) -> Result<(), String> {
        let SvgTransform {
            translation: [x, y],
            rotation_degrees,
            pivot: [px, py],
        } = transform;
        if ![x, y, rotation_degrees, px, py]
            .into_iter()
            .all(f32::is_finite)
        {
            return Err("SVG transform values must be finite".into());
        }
        self.0.entry(part.into()).or_default().transform = Some(transform);
        Ok(())
    }

    pub fn set_layer_visible(&mut self, part: impl Into<String>, visible: bool) {
        self.0.entry(part.into()).or_default().visible = Some(visible);
    }

    pub fn clear_part(&mut self, part: &str) {
        self.0.remove(part);
    }

    pub fn state_hash(&self) -> u64 {
        let mut hash = DefaultHasher::new();
        for (part, value) in &self.0 {
            part.hash(&mut hash);
            value.color.hash(&mut hash);
            value.visible.hash(&mut hash);
            value
                .transform
                .map(|tx| {
                    [
                        tx.translation[0],
                        tx.translation[1],
                        tx.rotation_degrees,
                        tx.pivot[0],
                        tx.pivot[1],
                    ]
                    .map(|value| if value == 0.0 { 0 } else { value.to_bits() })
                })
                .hash(&mut hash);
        }
        hash.finish()
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SchematicCacheStats {
    pub rasterizations: u64,
    pub hits: u64,
}

const CACHE_BYTES: usize = 64 * 1024 * 1024;
const CACHE_FRAMES: usize = 32;
const SVG_NS: &str = "http://www.w3.org/2000/svg";

struct Raster {
    key: String,
    state_hash: u64,
    state: SchematicState,
    dimensions: (u32, u32),
    pixels: Arc<Pixmap>,
}

#[derive(Default)]
pub struct SvgSchematicEngine {
    assets: BTreeMap<String, Asset>,
    rasters: VecDeque<Raster>,
    cached_bytes: usize,
    stats: SchematicCacheStats,
}

impl SvgSchematicEngine {
    pub fn insert(&mut self, key: impl Into<String>, xml: &str) -> Result<(), String> {
        let asset = Asset::parse(xml)?;
        let key = key.into();
        self.remove(&key);
        self.assets.insert(key, asset);
        Ok(())
    }

    pub fn remove(&mut self, key: &str) {
        self.assets.remove(key);
        self.rasters.retain(|raster| raster.key != key);
        self.cached_bytes = self
            .rasters
            .iter()
            .map(|raster| raster.pixels.data().len())
            .sum();
    }

    pub fn stats(&self) -> SchematicCacheStats {
        self.stats
    }

    pub fn rasterize(
        &mut self,
        key: &str,
        state: &SchematicState,
        width_px: u32,
        height_px: u32,
    ) -> Result<Arc<Pixmap>, String> {
        let hash = state.state_hash();
        let dimensions = (width_px, height_px);
        if let Some(index) = self.rasters.iter().position(|raster| {
            raster.state_hash == hash
                && raster.dimensions == dimensions
                && raster.key == key
                && raster.state == *state
        }) {
            let raster = self.rasters.remove(index).unwrap();
            let pixels = raster.pixels.clone();
            self.rasters.push_back(raster);
            self.stats.hits += 1;
            return Ok(pixels);
        }
        let asset = self.assets.get(key).ok_or("unknown SVG asset")?;
        let pixels = Arc::new(asset.render(state, width_px, height_px)?);
        self.stats.rasterizations += 1;
        let bytes = pixels.data().len();
        while self.rasters.len() >= CACHE_FRAMES
            || (!self.rasters.is_empty() && self.cached_bytes.saturating_add(bytes) > CACHE_BYTES)
        {
            self.cached_bytes -= self.rasters.pop_front().unwrap().pixels.data().len();
        }
        self.rasters.push_back(Raster {
            key: key.into(),
            state_hash: hash,
            state: state.clone(),
            dimensions,
            pixels: pixels.clone(),
        });
        self.cached_bytes += bytes;
        Ok(pixels)
    }
}

struct Asset {
    xml: String,
    tree: usvg::Tree,
    nodes: Vec<Element>,
    defs_offset: usize,
    tint_prefix: String,
}

struct Element {
    parent: Option<usize>,
    range: Range<usize>,
    insertion: usize,
    id: Option<String>,
    part: Option<String>,
    style: Option<Attribute>,
    transform: Option<Attribute>,
    paint: PaintElement,
}

struct Attribute {
    range: Range<usize>,
    value: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PaintElement {
    Container,
    Shape,
    Line,
}

impl Asset {
    fn parse(xml: &str) -> Result<Self, String> {
        let document = Document::parse(xml).map_err(|error| error.to_string())?;
        let tree = usvg::Tree::from_xmltree(&document, &svg_options())
            .map_err(|error| error.to_string())?;
        let mut nodes = Vec::new();
        let mut indices = BTreeMap::new();
        let mut tint_prefix = String::from("__schematic_tint_");
        let root = document.root_element();
        let defs_offset = tag_end(xml, root.range().start);
        for node in root.descendants().filter(|node| node.is_element()) {
            indices.insert(node.id().get_usize(), nodes.len());
            let parent = node
                .parent()
                .and_then(|parent| indices.get(&parent.id().get_usize()).copied());
            nodes.push(Element::new(node, parent, xml));
        }
        while nodes.iter().any(|node| {
            node.id
                .as_ref()
                .is_some_and(|id| id.starts_with(&tint_prefix))
        }) {
            tint_prefix.push('_');
        }
        Ok(Self {
            xml: xml.into(),
            tree,
            nodes,
            defs_offset,
            tint_prefix,
        })
    }

    fn render(&self, state: &SchematicState, width: u32, height: u32) -> Result<Pixmap, String> {
        let Some(xml) = self.apply(state) else {
            return rasterize_tree(&self.tree, width, height);
        };
        let tree = usvg::Tree::from_str(&xml, &svg_options()).map_err(|error| error.to_string())?;
        rasterize_tree(&tree, width, height)
    }

    fn apply(&self, state: &SchematicState) -> Option<String> {
        if state.0.is_empty() {
            return None;
        }
        let mut edits = Vec::new();
        let mut inherited = Vec::with_capacity(self.nodes.len());
        let mut filters = BTreeMap::new();
        for element in &self.nodes {
            let (parent_color, parent_hidden) =
                element.parent.map_or((None, false), |i| inherited[i]);
            if parent_hidden {
                inherited.push((None, true));
                continue;
            }
            let overrides =
                |name: &Option<String>| name.as_ref().and_then(|name| state.0.get(name));
            let id = overrides(&element.id);
            let part = overrides(&element.part);
            let color = id
                .and_then(|value| value.color)
                .or_else(|| part.and_then(|value| value.color))
                .or(parent_color);
            let visible = id
                .and_then(|value| value.visible)
                .or_else(|| part.and_then(|value| value.visible));
            let transform = id
                .and_then(|value| value.transform)
                .or_else(|| part.and_then(|value| value.transform));
            inherited.push((color, visible == Some(false)));
            let mut style = String::new();
            if visible == Some(false) {
                if element.parent.is_some() {
                    edits.push((element.range.clone(), String::new()));
                    continue;
                }
                style.push_str("display:none!important;");
            } else if visible == Some(true) {
                style.push_str("display:inline!important;visibility:visible!important;opacity:1!important;");
            }
            if let Some(color) = color {
                match element.paint {
                    PaintElement::Container => {}
                    PaintElement::Shape => {
                        let index = filters.len();
                        let number = filters.entry(color).or_insert(index);
                        write!(
                            style,
                            "filter:url(#{}{number})!important;",
                            self.tint_prefix
                        )
                        .unwrap();
                    }
                    PaintElement::Line => {
                        // A line has no object-space height or width to define a filter region.
                        let [r, g, b] = color;
                        write!(style, "stroke:#{r:02x}{g:02x}{b:02x}!important;").unwrap();
                    }
                }
            }
            if !style.is_empty() {
                if let Some(old) = &element.style {
                    style.push_str(&old.value);
                }
                element.edit_attribute("style", &style, element.style.as_ref(), &mut edits);
            }
            if let Some(transform) = transform {
                let old = element
                    .transform
                    .as_ref()
                    .map_or("", |value| value.value.as_str());
                let SvgTransform {
                    translation: [x, y],
                    rotation_degrees,
                    pivot: [px, py],
                } = transform;
                let replacement =
                    format!("{old} translate({x} {y}) rotate({rotation_degrees} {px} {py})");
                element.edit_attribute(
                    "transform",
                    &replacement,
                    element.transform.as_ref(),
                    &mut edits,
                );
            }
        }
        if !filters.is_empty() {
            let mut defs = format!("<defs xmlns=\"{SVG_NS}\">");
            for ([r, g, b], index) in filters {
                write!(
                    defs,
                    "<filter id=\"{}{index}\" x=\"-100%\" y=\"-100%\" width=\"300%\" height=\"300%\" color-interpolation-filters=\"sRGB\">\
                     <feColorMatrix type=\"matrix\" values=\"0 0 0 0 {} 0 0 0 0 {} 0 0 0 0 {} 0 0 0 1 0\"/></filter>",
                    self.tint_prefix, f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0,
                ).unwrap();
            }
            defs.push_str("</defs>");
            edits.push((self.defs_offset..self.defs_offset, defs));
        }
        if edits.is_empty() {
            return None;
        }
        edits.sort_by_key(|(range, _)| (range.start, range.end));
        let mut patched = String::with_capacity(self.xml.len());
        let mut cursor = 0;
        for (range, value) in edits {
            patched.push_str(&self.xml[cursor..range.start]);
            patched.push_str(&value);
            cursor = range.end;
        }
        patched.push_str(&self.xml[cursor..]);
        Some(patched)
    }
}

impl Element {
    fn new(node: Node<'_, '_>, parent: Option<usize>, xml: &str) -> Self {
        let range = node.range();
        let name_start = range.start + 1;
        let insertion = xml.as_bytes()[name_start..range.end]
            .iter()
            .position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'/' | b'>'))
            .map_or(name_start, |end| name_start + end);
        let attribute = |name| {
            node.attribute_node(name).map(|attribute| Attribute {
                range: attribute.range(),
                value: attribute.value().to_owned(),
            })
        };
        let paint = if node.tag_name().namespace() == Some(SVG_NS) {
            match node.tag_name().name() {
                "line" => PaintElement::Line,
                "rect" | "circle" | "ellipse" | "polygon" | "polyline" | "path" | "image"
                | "text" | "use" => PaintElement::Shape,
                _ => PaintElement::Container,
            }
        } else {
            PaintElement::Container
        };
        Self {
            parent,
            range,
            insertion,
            style: attribute("style"),
            transform: attribute("transform"),
            id: node.attribute("id").map(str::to_owned),
            part: node.attribute("data-part").map(str::to_owned),
            paint,
        }
    }

    fn edit_attribute(
        &self,
        name: &str,
        value: &str,
        old: Option<&Attribute>,
        edits: &mut Vec<(Range<usize>, String)>,
    ) {
        let value = value
            .replace('&', "&amp;")
            .replace('"', "&quot;")
            .replace('<', "&lt;");
        let (range, attribute) = match old {
            Some(old) => (old.range.clone(), format!("{name}=\"{value}\"")),
            None => (
                self.insertion..self.insertion,
                format!(" {name}=\"{value}\""),
            ),
        };
        edits.push((range, attribute));
    }
}

fn tag_end(source: &str, start: usize) -> usize {
    let mut quote = None;
    for (index, byte) in source.bytes().enumerate().skip(start) {
        match quote {
            Some(open) if byte == open => quote = None,
            None if matches!(byte, b'\'' | b'"') => quote = Some(byte),
            None if byte == b'>' => return index + 1,
            _ => {}
        }
    }
    unreachable!("validated XML element has no opening tag")
}

#[cfg(test)]
mod tests {
    use super::{SchematicState, SvgSchematicEngine};

    #[test]
    fn set_layer_visible_true_reveals_opacity_zero_callout_and_false_hides_it() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 32 32" width="32" height="32">
            <style>.badge { opacity: 0; }</style>
            <g id="callout" class="badge"><rect x="4" y="4" width="24" height="24" fill="#ff3322"/></g>
        </svg>"##;
        let mut engine = SvgSchematicEngine::default();
        engine.insert("test", svg).unwrap();

        let hidden = engine
            .rasterize("test", &SchematicState::default(), 32, 32)
            .unwrap();
        assert_eq!(hidden.pixel(16, 16).unwrap().alpha(), 0);

        let mut shown_state = SchematicState::default();
        shown_state.set_layer_visible("callout", true);
        let shown = engine.rasterize("test", &shown_state, 32, 32).unwrap();
        assert!(
            shown.pixel(16, 16).unwrap().red() > 200 && shown.pixel(16, 16).unwrap().alpha() > 200,
            "expected opacity:0 callout to become visible"
        );

        let mut off_state = SchematicState::default();
        off_state.set_layer_visible("callout", false);
        let off = engine.rasterize("test", &off_state, 32, 32).unwrap();
        assert_eq!(off.pixel(16, 16).unwrap().alpha(), 0);
    }
}
