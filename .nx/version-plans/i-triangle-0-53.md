---
nanoraster: patch
---

Section caps triangulate with i_triangle 0.53, which brings i_overlay 9 and
i_shape 5 and resolves RUSTSEC-2026-0685 (`IntTriangle::set_neighbor` and
`remove_neighbor` could write out of bounds; NanoRaster never called them).
Cap pixels are unchanged on the section fixtures but for a single outline
pixel where a cap meets a cut edge.
