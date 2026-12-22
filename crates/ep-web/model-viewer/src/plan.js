import * as THREE from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { LineMaterial } from "three/addons/lines/LineMaterial.js";
import { LineSegments2 } from "three/addons/lines/LineSegments2.js";
import { LineSegmentsGeometry } from "three/addons/lines/LineSegmentsGeometry.js";
import { createLoader, disposeMaterials, disposeModel } from "./loader.js";

// Beides wie in der Draufsicht, siehe `src/dmx/map.rs`.
const REACH = 22; // so weit darf man danebentippen, in Bildpunkten
const THRESHOLD = 5; // erst ab hier ist es ein Ziehen und kein Antippen

const VIEW = new THREE.Vector3(0.2, 0.55, 1).normalize();
const CABLE_REACH = 6;
// Halbmesser in Metern. Von nah wachsen die Zeichen mit, von fern schrumpfen
// sie, damit dichte Reihen nicht zusammenlaufen.
const MIN_SIZE = 0.12;
const MAX_SIZE = 0.35;
const FAR_SHARE = 0.45; // kleiner als dieser Anteil werden sie auch von fern nie
const LABEL_WIDTH = 34; // so viel Platz braucht eine Nummer, in Bildpunkten

/**
 * Halbmesser in Bildpunkten, Farbe und Form je Status. Die Formen sind
 * verschieden, damit man nicht auf Farben angewiesen ist.
 */
const LOOKS = {
  node: { radius: 11, color: "ink", shape: () => new THREE.BoxGeometry(2, 1.5, 2) },
  ready: { radius: 7, color: "main", shape: () => new THREE.SphereGeometry(1, 14, 10) },
  open: { radius: 8, color: "main", shape: () => new THREE.TorusGeometry(0.8, 0.2, 8, 24) },
  silent: { radius: 5, color: "soft", shape: () => new THREE.TorusGeometry(0.8, 0.2, 6, 16) },
  fault: { radius: 10, color: "hot", shape: () => new THREE.OctahedronGeometry(1.2) },
};

/** Im Plan zeigt y nach hinten und z nach oben, bei three.js y nach oben. */
const toScene = ([x, y, z]) => new THREE.Vector3(x, z, -y);
const toPlan = ({ x, y, z }) => [x, -z, y].map((value) => Math.round(value * 100) / 100 + 0);
const meters = (value) => value.toLocaleString("de-DE", { maximumFractionDigits: 2 });

/**
 * Ein Kabelweg entlang der Achsen, wie der Planer die Länge rechnet: hinauf zur
 * höheren Stelle, quer, in die Tiefe und wieder hinunter.
 */
function corners(from, to) {
  const top = Math.max(from.y, to.y);
  return [
    from,
    new THREE.Vector3(from.x, top, from.z),
    new THREE.Vector3(to.x, top, from.z),
    new THREE.Vector3(to.x, top, to.z),
    to,
  ];
}

/**
 * Zeigt Geräte, Nodes und Kabel in `host`, das eine Höhe haben muss. Wirft einen
 * Fehler, wenn der Browser kein 3D kann.
 *
 * @param {HTMLElement} host
 * @param {object} options
 * @param {string} options.label  Beschreibung für Vorleseprogramme
 * @param {(id: string, at: number[]) => void} options.onMove
 * @param {(from: string, to: string) => void} options.onCable
 * @param {(id: string) => void} options.onOpen
 * Nach `onMove` und `onCable` bleibt alles stehen, bis `release` kommt.
 */
export function mountPlan(host, { label, onMove, onCable, onOpen }) {
  const canvas = document.createElement("canvas");
  canvas.setAttribute("role", "img");
  canvas.setAttribute("aria-label", label);
  const renderer = new THREE.WebGLRenderer({ canvas, antialias: true, alpha: true });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
  // Nummern liegen als eigenes Bild darüber, damit sie immer lesbar sind.
  const overlay = document.createElement("canvas");
  overlay.setAttribute("aria-hidden", "true");
  const pen = overlay.getContext("2d");
  host.append(canvas, overlay);

  const gone = new AbortController();
  const listen = (target, type, handler, options = {}) =>
    target.addEventListener(type, handler, { ...options, signal: gone.signal });

  const scene = new THREE.Scene();
  const camera = new THREE.PerspectiveCamera(45, 1, 0.1, 1000);
  scene.add(new THREE.HemisphereLight(0xffffff, 0x999999, 2.6));
  const sun = new THREE.DirectionalLight(0xffffff, 1.2);
  sun.position.set(-1, 3, 2);
  scene.add(sun);
  const controls = new OrbitControls(camera, canvas);
  controls.maxPolarAngle = Math.PI * 0.55; // etwas von unten, wie vom Boden zur Traverse
  controls.minDistance = 1;
  controls.maxDistance = 2000;
  controls.addEventListener("change", draw);

  let plan = { marks: [], routes: [], focus: null, tool: "move", cell: 1 };
  let places = new Map(); // Kennung -> Stelle in der Szene
  let held = null; // was gerade gezogen wird
  let isSaving = false;
  let colors = {};
  let width = 0;
  let height = 0;
  // Solange niemand die Ansicht ändert, ist immer alles zu sehen.
  let isChosen = false;

  /* ---------- Farben ---------- */

  const probe = document.createElement("span");
  probe.hidden = true;
  host.append(probe);
  const dot = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
  function readColors() {
    for (const name of ["main", "ink", "soft", "hot", "line", "field"]) {
      probe.style.color = `var(--${name})`;
      // Der Browser rechnet jede Schreibweise in Farbwerte um.
      dot.fillStyle = getComputedStyle(probe).color;
      dot.fillRect(0, 0, 1, 1);
      const [r, g, b] = dot.getImageData(0, 0, 1, 1).data;
      colors[name] = new THREE.Color().setRGB(r / 255, g / 255, b / 255, THREE.SRGBColorSpace);
    }
  }
  const dimmed = (color) => color.clone().lerp(colors.field, 0.82);
  const themes = new MutationObserver(recolor);
  themes.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  listen(window.matchMedia("(prefers-color-scheme: dark)"), "change", recolor);
  function recolor() {
    readColors();
    glass.color.copy(colors.soft);
    rebuild();
  }

  /* ---------- Szene ---------- */

  const symbols = new Map(); // Status -> InstancedMesh
  const cableMaterial = new LineMaterial({ vertexColors: true, linewidth: 2.5 });
  const faultMaterial = new LineMaterial({ vertexColors: true, linewidth: 3.5, dashed: true });
  const extraMaterial = new LineMaterial({ vertexColors: true, linewidth: 1.5 });
  const cables = new THREE.Group();
  const extras = new THREE.Group(); // neues Kabel und Höhenlinien
  let floor = null;
  scene.add(cables, extras);

  const isDim = (universes) => plan.focus !== null && !universes.includes(plan.focus);

  function clear(group) {
    for (const one of group.children) one.geometry.dispose();
    group.clear();
  }
  /** `parts` sind Paare aus Eckpunkten und Farbe. */
  function lines(parts, material) {
    const points = [];
    const tints = [];
    for (const [stops, color] of parts) {
      for (let index = 1; index < stops.length; index++) {
        if (stops[index].equals(stops[index - 1])) continue;
        points.push(...stops[index - 1].toArray(), ...stops[index].toArray());
        tints.push(...color.toArray(), ...color.toArray());
      }
    }
    if (!points.length) return null;
    const geometry = new LineSegmentsGeometry().setPositions(points).setColors(tints);
    const segments = new LineSegments2(geometry, material);
    if (material.dashed) segments.computeLineDistances();
    segments.frustumCulled = false;
    return segments;
  }

  function placeOf(id) {
    return held?.moves && held.id === id ? held.at : places.get(id);
  }
  function wayOf(route) {
    const stops = route.stops.map(placeOf).filter(Boolean);
    return stops.flatMap((stop, index) => (index ? corners(stops[index - 1], stop).slice(1) : [stop]));
  }
  function drawCables() {
    clear(cables);
    const good = [];
    const bad = [];
    for (const route of plan.routes) {
      const color = route.isFaulty ? colors.hot : colors.main;
      const part = [wayOf(route), isDim([route.universe]) ? dimmed(color) : color];
      (route.isFaulty ? bad : good).push(part);
    }
    for (const group of [lines(good, cableMaterial), lines(bad, faultMaterial)]) {
      if (group) cables.add(group);
    }
  }
  function drawExtras() {
    clear(extras);
    const parts = [];
    // Die Linie zum Boden zeigt, wo etwas steht.
    const toFloor = (at) => [at, new THREE.Vector3(at.x, 0, at.z)];
    for (const mark of plan.marks) {
      const color = isDim(mark.universes) ? dimmed(colors.soft) : colors.soft;
      if (mark.status === "node" || held?.id === mark.id) parts.push([toFloor(placeOf(mark.id)), color]);
    }
    if (held?.isDrag && !held.moves) {
      const end = held.target ? places.get(held.target) : held.at;
      const color = held.target ? colors.main : colors.soft;
      parts.push([corners(places.get(held.id), end), color]);
    }
    const group = lines(parts, extraMaterial);
    if (group) extras.add(group);
  }

  function rebuild() {
    for (const mesh of symbols.values()) {
      scene.remove(mesh);
      mesh.geometry.dispose();
      mesh.material.dispose();
      mesh.dispose();
    }
    symbols.clear();
    for (const [status, look] of Object.entries(LOOKS)) {
      const marks = plan.marks.filter((mark) => mark.status === status);
      if (!marks.length) continue;
      const mesh = new THREE.InstancedMesh(look.shape(), new THREE.MeshLambertMaterial(), marks.length);
      mesh.frustumCulled = false; // die Größe ändert sich mit dem Abstand
      mesh.userData.marks = marks;
      const color = colors[look.color];
      marks.forEach((mark, index) => {
        mesh.setColorAt(index, isDim(mark.universes) ? dimmed(color) : color);
      });
      symbols.set(status, mesh);
      scene.add(mesh);
    }
    drawFloor();
    drawCables();
    drawExtras();
    draw();
  }

  function drawFloor() {
    if (floor) {
      scene.remove(floor);
      floor.dispose();
    }
    const box = new THREE.Box3().setFromPoints([...places.values()]);
    if (box.isEmpty()) box.expandByPoint(new THREE.Vector3());
    const center = box.getCenter(new THREE.Vector3());
    const size = box.getSize(new THREE.Vector3());
    const cells = 2 * Math.ceil(Math.max(size.x, size.z) / plan.cell / 2 + 2);
    floor = new THREE.GridHelper(cells * plan.cell, cells, colors.line, colors.line);
    // Auf ganze Kästchen, damit das Raster beim Verschieben stehen bleibt.
    const snap = (value) => Math.round(value / plan.cell) * plan.cell;
    floor.position.set(snap(center.x), 0, snap(center.z));
    scene.add(floor);
  }

  /* ---------- Location ---------- */

  // Durchsichtig, sonst verdecken Wände und Decke den Plan.
  const glass = new THREE.MeshLambertMaterial({
    transparent: true,
    opacity: 0.16,
    flatShading: true, // viele Modelle bringen keine Angaben zum Licht mit
    depthWrite: false,
    side: THREE.DoubleSide,
  });
  const site = new THREE.Group(); // ihr Nullpunkt ist die Mitte des Modells am Boden
  scene.add(site);
  let wanted = 0; // zählt mit, falls sich beim Laden jemand umentscheidet

  function clearLocation() {
    for (const model of site.children) {
      model.traverse((one) => one.isMesh && one.geometry.dispose());
    }
    site.clear();
    draw();
  }
  async function setLocation(data) {
    const turn = ++wanted;
    clearLocation();
    if (!data) return;
    const { scene: model } = await createLoader().parseAsync(data, "");
    if (turn !== wanted) {
      disposeModel(model);
      return;
    }
    const box = new THREE.Box3().setFromObject(model);
    if (box.isEmpty()) throw new Error("In dieser Datei ist nichts zu sehen.");
    model.traverse((one) => {
      if (!one.isMesh) return;
      disposeMaterials(one);
      one.material = glass;
    });
    const center = box.getCenter(new THREE.Vector3());
    model.position.sub(center.setY(box.min.y));
    site.add(model);
    draw();
  }

  /* ---------- Zeichnen ---------- */

  let frame = 0;
  // Nur wenn sich etwas geändert hat, das schont den Akku.
  function draw() {
    frame ||= requestAnimationFrame(render);
  }

  /** Meter je Bildpunkt an dieser Stelle. */
  function scaleAt(at) {
    const depth = _look.subVectors(at, camera.position).dot(camera.getWorldDirection(_direction));
    return (2 * Math.max(depth, 0) * Math.tan((camera.fov * Math.PI) / 360)) / Math.max(height, 1);
  }
  const _look = new THREE.Vector3();
  const _direction = new THREE.Vector3();
  const _point = new THREE.Vector3();
  const _matrix = new THREE.Matrix4();
  const _size = new THREE.Vector3();
  const UPRIGHT = new THREE.Quaternion();

  /** Bildpunkte auf der Fläche und Abstand, oder nichts, wenn es hinter der Kamera liegt. */
  function project(at) {
    _point.copy(at).project(camera);
    if (_point.z < -1 || _point.z > 1) return null;
    return { x: ((_point.x + 1) / 2) * width, y: ((1 - _point.y) / 2) * height, depth: _point.z };
  }

  function render() {
    frame = 0;
    if (!width || !height) return;
    const distance = camera.position.distanceTo(controls.target);
    camera.near = Math.max(0.02, distance / 200);
    camera.far = distance * 4 + 2000;
    camera.updateProjectionMatrix();
    camera.updateMatrixWorld();
    for (const [status, mesh] of symbols) {
      const isRing = status === "open" || status === "silent";
      mesh.userData.marks.forEach((mark, index) => {
        const at = placeOf(mark.id);
        const wanted = scaleAt(at) * LOOKS[status].radius;
        const size = Math.max(MIN_SIZE, FAR_SHARE * wanted, Math.min(wanted, MAX_SIZE));
        // Ringe drehen sich zur Kamera, sonst wären sie von der Seite ein Strich.
        _matrix.compose(at, isRing ? camera.quaternion : UPRIGHT, _size.setScalar(size));
        mesh.setMatrixAt(index, _matrix);
      });
      mesh.instanceMatrix.needsUpdate = true;
    }
    renderer.render(scene, camera);
    drawLabels();
  }

  function drawLabels() {
    const ratio = renderer.getPixelRatio();
    pen.setTransform(ratio, 0, 0, ratio, 0, 0);
    pen.clearRect(0, 0, width, height);
    pen.textAlign = "center";
    pen.lineJoin = "round";
    const write = (text, x, y, color, font = "550 11px") => {
      pen.font = `${font} ${getComputedStyle(host).fontFamily}`;
      pen.lineWidth = 3;
      pen.strokeStyle = colors.field.getStyle();
      pen.strokeText(text, x, y);
      pen.fillStyle = color.getStyle();
      pen.fillText(text, x, y);
    };
    const spots = plan.marks.map((mark) => ({ mark, at: project(placeOf(mark.id)) }));
    const shown = spots.filter(({ at }) => at && at.x > 0 && at.x < width && at.y > 0 && at.y < height);
    // Vorn vor hinten und Nodes zuerst. Was keinen Platz mehr hat, bleibt ohne Nummer.
    const rank = ({ mark, at }) => (mark.status === "node" ? 0 : 2) + at.depth;
    shown.sort((a, b) => rank(a) - rank(b));
    const taken = [];
    const isTaken = ({ x, y }) =>
      taken.some((one) => Math.abs(one.x - x) < LABEL_WIDTH && Math.abs(one.y - y) < 14);
    for (const { mark, at } of shown) {
      if (isDim(mark.universes)) continue;
      if (mark.status === "fault") write("!", at.x, at.y + 5, colors.field, "800 15px");
      if (held?.id === mark.id && held.isDrag && held.moves) continue;
      if (mark.status !== "node" && isTaken(at)) continue;
      taken.push(at);
      write(mark.label, at.x, at.y + 24, colors.ink);
    }
    if (!held?.isDrag) return;
    if (held.moves) {
      const at = project(held.at);
      const [x, y, z] = toPlan(held.at);
      const text = held.tool === "height" ? `Höhe ${meters(z)} m` : `Quer ${meters(x)} m, Tiefe ${meters(y)} m`;
      if (at) write(text, Math.min(Math.max(at.x, 80), width - 80), Math.max(at.y - 20, 16), colors.ink, "700 14px");
    } else if (held.target) {
      const at = project(places.get(held.target));
      if (!at) return;
      pen.beginPath();
      pen.arc(at.x, at.y, 16, 0, Math.PI * 2);
      pen.lineWidth = 4;
      pen.strokeStyle = colors.hot.getStyle();
      pen.stroke();
    }
  }

  const sizes = new ResizeObserver(() => {
    width = host.clientWidth;
    height = host.clientHeight;
    if (!width || !height) return;
    camera.aspect = width / height;
    camera.updateProjectionMatrix();
    renderer.setSize(width, height, false);
    overlay.width = canvas.width;
    overlay.height = canvas.height;
    if (!isChosen) showAll();
    draw();
  });
  sizes.observe(host);

  function showAll() {
    const box = new THREE.Box3().setFromPoints([...places.values()]);
    if (box.isEmpty() || !height) return;
    isChosen = false;
    box.getCenter(controls.target);
    // Von vorn und etwas von oben, wie aus dem Publikum.
    camera.position.copy(controls.target).add(VIEW);
    camera.lookAt(controls.target);
    const tall = Math.tan((camera.fov * Math.PI) / 360) * 0.82; // Rand für die Namen
    const turn = camera.quaternion.clone().invert();
    let distance = 4;
    for (const place of places.values()) {
      _point.subVectors(place, controls.target).applyQuaternion(turn);
      const needed = Math.max(Math.abs(_point.y) / tall, Math.abs(_point.x) / tall / camera.aspect);
      distance = Math.max(distance, needed + _point.z);
    }
    camera.position.copy(controls.target).addScaledVector(VIEW, distance);
    controls.update();
    draw();
  }

  /* ---------- Bedienung ---------- */

  function pixel(event) {
    const box = canvas.getBoundingClientRect();
    return { x: event.clientX - box.left, y: event.clientY - box.top };
  }
  function hit(at, without) {
    let best = null;
    for (const mark of plan.marks) {
      const spot = mark.id !== without && project(places.get(mark.id));
      if (!spot) continue;
      const distance = Math.hypot(spot.x - at.x, spot.y - at.y);
      if (distance > REACH) continue;
      // Liegen zwei übereinander, gilt das vordere.
      const isNearer = !best || distance < best.distance - 2;
      if (isNearer || (distance < best.distance + 2 && spot.depth < best.depth)) {
        best = { mark, distance, depth: spot.depth };
      }
    }
    return best?.mark ?? null;
  }
  function hitCable(at) {
    const point = new THREE.Vector3(at.x, at.y, 0);
    const near = new THREE.Vector3();
    const line = new THREE.Line3();
    for (const route of plan.routes) {
      const way = wayOf(route).map(project);
      for (let index = 1; index < way.length; index++) {
        const [from, to] = [way[index - 1], way[index]];
        if (!from || !to) continue;
        line.set(new THREE.Vector3(from.x, from.y, 0), new THREE.Vector3(to.x, to.y, 0));
        line.closestPointToPoint(point, true, near);
        if (near.distanceTo(point) <= CABLE_REACH) return route;
      }
    }
    return null;
  }

  const ray = new THREE.Raycaster();
  /** Wo der Zeiger in der Höhe von `level` liegt. */
  function onLevel({ x, y }, level) {
    ray.setFromCamera(new THREE.Vector2((x / width) * 2 - 1, 1 - (y / height) * 2), camera);
    const plane = new THREE.Plane(new THREE.Vector3(0, 1, 0), -level);
    const at = ray.ray.intersectPlane(plane, new THREE.Vector3());
    // Fast waagerecht gesehen läge die Stelle sonst Kilometer weit weg.
    const limit = 5 * camera.position.distanceTo(controls.target);
    return at && at.distanceTo(camera.position) < limit ? at : null;
  }
  function follow(now) {
    const { origin, start, tool } = held;
    if (tool === "height") {
      const tilt = Math.max(0.2, Math.cos(Math.asin(camera.getWorldDirection(_direction).y)));
      held.at = origin.clone();
      held.at.y += ((start.y - now.y) * scaleAt(origin)) / tilt;
    } else {
      const from = onLevel(start, origin.y);
      const to = onLevel(now, origin.y);
      if (from && to) held.at = origin.clone().add(to.sub(from));
    }
    if (held.moves) {
      held.at = toScene(toPlan(held.at));
      drawCables();
    } else {
      held.target = hit(now, held.id)?.id ?? null;
    }
    drawExtras();
    draw();
  }
  function letGo() {
    held = null;
    controls.enabled = true;
    drawCables();
    drawExtras();
    draw();
  }

  let isReplaying = false;
  // Vor der Steuerung der Kamera: Über einem Gerät zieht man das Gerät.
  const first = { capture: true };
  listen(
    host,
    "pointerdown",
    (event) => {
      if (isReplaying) return;
      isChosen = true;
      if (held && !isSaving) {
        // Ein zweiter Finger heißt zoomen. Die Kamera kennt den ersten noch nicht.
        const { down } = held;
        letGo();
        isReplaying = true;
        canvas.dispatchEvent(new PointerEvent("pointerdown", down));
        isReplaying = false;
        return;
      }
      if (event.button !== 0 || event.ctrlKey || event.shiftKey || isSaving) return;
      const start = pixel(event);
      const mark = hit(start);
      if (!mark) return;
      controls.enabled = false;
      canvas.setPointerCapture(event.pointerId);
      const origin = places.get(mark.id);
      const { tool } = plan;
      held = { id: mark.id, tool, moves: tool !== "cable", origin, at: origin, start, target: null, isDrag: false, down: event };
    },
    first,
  );
  listen(canvas, "pointermove", (event) => {
    const now = pixel(event);
    if (held) {
      if (isSaving || event.pointerId !== held.down.pointerId) return;
      if (!held.isDrag && Math.hypot(now.x - held.start.x, now.y - held.start.y) < THRESHOLD) return;
      held.isDrag = true;
      follow(now);
    } else if (event.pointerType === "mouse" && !event.buttons) {
      const mark = hit(now);
      canvas.title = (mark ?? hitCable(now))?.title ?? "";
      canvas.classList.toggle("over", !!mark);
    }
  });
  listen(canvas, "pointerup", (event) => {
    if (!held || isSaving || event.pointerId !== held.down.pointerId) return;
    const { id, isDrag, moves, at, target } = held;
    if (!isDrag || (!moves && !target)) {
      letGo();
      if (!isDrag) onOpen(id);
      return;
    }
    isSaving = true;
    if (moves) onMove(id, toPlan(at));
    else onCable(id, target);
  });
  listen(canvas, "pointercancel", (event) => {
    if (held && !isSaving && event.pointerId === held.down.pointerId) letGo();
  });
  // Ohne Strg scrollt die Seite wie gewohnt, genau wie bei der Draufsicht.
  listen(
    host,
    "wheel",
    (event) => {
      if (event.ctrlKey) isChosen = true;
      else event.stopPropagation();
    },
    first,
  );
  listen(canvas, "webglcontextrestored", draw);

  readColors();
  glass.color.copy(colors.soft);

  return {
    /** Zeigt den Inhalt einer .glb-Datei hinter dem Plan, ohne `data` nichts. */
    setLocation,
    /** Stelle im Plan in Metern und Drehung in Grad, von oben gegen den Uhrzeiger. */
    placeLocation(at, degrees) {
      site.position.copy(toScene(at));
      site.rotation.y = (degrees * Math.PI) / 180;
      draw();
    },
    update(next) {
      plan = next;
      places = new Map(plan.marks.map((mark) => [mark.id, toScene(mark.at)]));
      canvas.classList.toggle("cabling", plan.tool === "cable");
      // Anderswo gelöscht, während man es festhält
      if (held && !places.has(held.id)) letGo();
      if (held?.target && !places.has(held.target)) held.target = null;
      rebuild();
      if (!isChosen) showAll();
    },
    release() {
      isSaving = false;
      letGo();
    },
    zoom(factor) {
      isChosen = true;
      const way = camera.position.clone().sub(controls.target);
      way.setLength(Math.min(Math.max(way.length() * factor, controls.minDistance), controls.maxDistance));
      camera.position.copy(controls.target).add(way);
      controls.update();
      draw();
    },
    showAll,
    dispose() {
      gone.abort();
      wanted++;
      clearLocation();
      glass.dispose();
      cancelAnimationFrame(frame);
      frame = -1; // danach zeichnet nichts mehr
      sizes.disconnect();
      themes.disconnect();
      controls.dispose();
      clear(cables);
      clear(extras);
      for (const mesh of symbols.values()) {
        mesh.geometry.dispose();
        mesh.material.dispose();
        mesh.dispose();
      }
      floor?.dispose();
      for (const material of [cableMaterial, faultMaterial, extraMaterial]) material.dispose();
      renderer.dispose();
      renderer.forceContextLoss(); // Browser erlauben nur wenige gleichzeitig
      host.replaceChildren();
    },
  };
}
