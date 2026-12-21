---
nanoraster: patch
---

An implicit surface whose function overstates its distance no longer loses
pixels on thin walls. The march holds a safe radius to the distance the ray
travelled since its last sample, and a ray that finds a larger one steps half
its radius from there on. A scaled ellipsoid used as a scoop returns such
distances near its centre. Functions that return a distance or less draw as
before.
