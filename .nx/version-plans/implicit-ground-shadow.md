---
nanoraster: patch
---

An implicit surface casts its ground shadow from its own shape. Two
orthographic passes trace a 64 x 64 grid of vertical rays through the
surface with its own march, and the spans close into a solid that the ground
bakes like a mesh. The surface's bounding box no longer casts a square
shadow sized to its declared bounds. A surface that no ray finds casts
nothing. Mesh scenes are unchanged.
