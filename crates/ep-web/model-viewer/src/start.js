import * as THREE from "three";

const DOWN = new THREE.Vector3(0, -1, 0);
const UP = new THREE.Vector3(0, 1, 0);
const GRID = 24; // Proben je Richtung
const FAR = 40; // weiter zu sehen macht einen Platz nicht besser
const DIRECTIONS = Array.from({ length: 12 }, (_, i) => {
  const yaw = (i / 12) * Math.PI * 2;
  return { yaw, dir: new THREE.Vector3(-Math.sin(yaw), 0, -Math.cos(yaw)) };
});

/**
 * Sucht einen Platz zum Losgehen: fester Boden, genug Kopffreiheit, möglichst
 * ein Dach darüber und viel Platz ringsum. Gibt es keinen, beginnt man
 * fliegend vor dem Modell.
 */
export function findStart(collider, bounds, { height, eye }) {
  const size = bounds.getSize(new THREE.Vector3());
  const ray = new THREE.Ray();
  const cast = (x, y, z, dir, far) => {
    ray.origin.set(x, y, z);
    ray.direction.copy(dir);
    const hit = collider.raycastFirst(ray, THREE.DoubleSide, 0, far);
    return hit && hit.distance <= far ? hit.distance : null;
  };

  let best = null;
  for (let i = 0; collider && i < GRID * GRID; i++) {
    const x = bounds.min.x + (size.x * ((i % GRID) + 0.5)) / GRID;
    const z = bounds.min.z + (size.z * (Math.floor(i / GRID) + 0.5)) / GRID;
    let y = bounds.max.y + 1;
    for (let level = 0; level < 12; level++) {
      const drop = cast(x, y, z, DOWN, y - bounds.min.y + 1);
      if (drop === null) break;
      const floor = y - drop;
      y = floor - 0.05;
      const headroom = cast(x, floor + 0.05, z, UP, size.y + 1);
      if (headroom !== null && headroom < height) continue;
      let sum = 0,
        near = FAR,
        far = null;
      for (const { yaw, dir } of DIRECTIONS) {
        const free = cast(x, floor + eye, z, dir, FAR) ?? FAR;
        // Knie statt Augen, damit niemand zwischen Stühlen beginnt
        near = Math.min(near, cast(x, floor + 0.5, z, dir, FAR) ?? FAR);
        sum += free;
        if (!far || free > far.free) far = { free, yaw };
      }
      if (near < 0.4) continue;
      const score = sum / DIRECTIONS.length + (headroom === null ? 0 : 1000);
      if (!best || score > best.score) best = { score, x, y: floor, z, yaw: far.yaw };
    }
  }
  if (best) return { x: best.x, y: best.y, z: best.z, yaw: best.yaw, pitch: 0, mode: "walk" };

  const center = bounds.getCenter(new THREE.Vector3());
  const away = Math.max(size.x, size.y, size.z) + 1;
  return {
    x: center.x,
    y: center.y + size.y / 2 - eye,
    z: center.z + away,
    yaw: 0,
    pitch: -0.3,
    mode: "spectator",
  };
}
