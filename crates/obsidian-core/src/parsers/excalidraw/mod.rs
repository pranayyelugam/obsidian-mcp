//! Obsidian Excalidraw scene parser, lossless Markdown/JSON codec, graph extractor,
//! hierarchical/layered diagram creator, and structural patch engine.

mod codec;
mod graph;
mod layout;
mod model;
mod patch;

pub use codec::{parse_excalidraw, serialize_parsed_excalidraw};
pub use graph::{TextAssignments, build_semantic_graph, classify_text_assignments};
pub use layout::create_excalidraw_md;
pub use model::{
    BoundElementRef, EXCALIDRAW_BANNER, EdgeDirection, ElementBinding, ExcalidrawChunk,
    ExcalidrawEdgeSpec, ExcalidrawElement, ExcalidrawNodeSpec, ExcalidrawPatchOp, ExcalidrawScene,
    ExcalidrawSemanticGraph, ParsedExcalidraw, SemanticEdge, SemanticFrame, SemanticNode,
    SemanticText,
};
pub use patch::patch_excalidraw_md;

#[cfg(test)]
mod tests {
    use super::layout::rect_borders_intersect_box;
    use crate::parsers::lz_string;
    include!("tests.rs");
}
