//! gdt-assets3d: genre-agnostic 3D asset interchange and GPU texture
//! compression tools (glTF/GLB, OBJ, BC1/BC3, ETC1/ETC2, KTX2, vertex
//! cache, meshlets, tangent frames). Each tool is a thin `a3d-*` binary
//! over one module here.

// Index loops over fixed-size pixel/vertex arrays read more clearly than
// zipped iterators in the codecs.
#![allow(clippy::needless_range_loop)]

pub mod bc1;
pub mod common;
pub mod etc2;
pub mod gltf;
pub mod gltf_inspect;
pub mod gltf_optimize;
pub mod gltf_validate;
pub mod ktx2;
pub mod meshlet;
pub mod obj2gltf;
pub mod tangent_check;
pub mod vcache;
