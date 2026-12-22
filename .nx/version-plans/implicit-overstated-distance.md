---
nanoraster: patch
---

An implicit surface whose function overstates its distance no longer loses
pixels on thin walls. The march holds a safe radius to the distance the ray
travelled since its last sample, and a step from a held radius takes half of
it. A scaled ellipsoid used as a scoop returns such distances near its centre.
A function that returns its distance draws as before.
