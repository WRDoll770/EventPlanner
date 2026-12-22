import * as THREE from "three";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";
import { RoomEnvironment } from "three/addons/environments/RoomEnvironment.js";
import { MeshoptDecoder } from "three/addons/libs/meshopt_decoder.module.js";
import { MeshBVH, acceleratedRaycast, computeBoundsTree, disposeBoundsTree } from "three-mesh-bvh";
import { TEMPLATE } from "./template.js";
import { findStart } from "./start.js";

THREE.BufferGeometry.prototype.computeBoundsTree = computeBoundsTree;
THREE.BufferGeometry.prototype.disposeBoundsTree = disposeBoundsTree;
THREE.Mesh.prototype.raycast = acceleratedRaycast;

/* ======================================================================
   Konfiguration
   ====================================================================== */
const CFG = {
  radius: 0.22, // Körperradius (m) – schmal genug für die Stuhlreihen
  height: 1.8, // Körpergröße
  eye: 1.65, // Augenhöhe
  stepHeight: 0.35, // max. Stufenhöhe, die automatisch erstiegen wird
  stepDown: 0.5, // max. Absatz, an dem man beim Gehen "kleben" bleibt (Treppe runter)
  crouchHeight: 1.15, // min. Körperhöhe beim (automatischen) Ducken
  walkSpeed: 4.0,
  sprintSpeed: 7.0,
  flySpeed: 9.0,
  spectatorSpeed: 9.0,
  gravity: 22,
  jumpSpeed: 6.8, // ≈ 1,05 m Sprunghöhe
  accelGround: 14,
  accelAir: 2.5,
  accelFly: 8,
  doubleTapMs: 300,
};

// Elemente, durch die man hindurchgehen kann (Vorhänge)
const PASSABLE_PATTERN = /curtain|vorhang|vorhaeng|vorhäng|drape/i;

const COARSE = "(hover: none) and (pointer: coarse)";

/**
 * Zeigt ein Modell in `host`, das eine Höhe haben muss.
 *
 * @param {HTMLElement} host
 * @param {object} options
 * @param {ArrayBuffer} options.data  Inhalt der .glb-Datei
 * @param {{x,y,z,yaw,pitch}|null} [options.start]  gemerkter Startpunkt
 * @param {(start) => void} [options.onStart]  neuer Startpunkt, zum Speichern
 * @returns {() => void}  räumt alles wieder auf
 */
export function mountViewer(host, { data, start = null, onStart = null }) {
  const root = document.createElement("div");
  root.className = "mv";
  root.innerHTML = TEMPLATE; // fester Text, nie etwas aus dem Modell
  host.append(root);
  const $ = (id) => root.querySelector(`[data-id="${id}"]`);
  const canvas = $("view");
  const gone = new AbortController();
  // Alle Zuhörer enden mit dem Aufräumen.
  const listen = (target, type, handler, options = {}) =>
    target.addEventListener(type, handler, { ...options, signal: gone.signal });
  let dirty = true; // nur zeichnen, wenn sich etwas geändert hat
  $("setStart").hidden = !onStart;

  /* ======================================================================
   Renderer / Szene
   ====================================================================== */
  let renderer;
  try {
    renderer = new THREE.WebGLRenderer({ canvas, antialias: true });
  } catch (err) {
    console.error(err);
    fail("Dieser Browser kann gerade kein 3D anzeigen.");
    return () => {
      gone.abort();
      root.remove();
    };
  }
  renderer.setPixelRatio(Math.min(window.devicePixelRatio, 2));
  renderer.toneMapping = THREE.NeutralToneMapping;

  const scene = new THREE.Scene();
  scene.background = new THREE.Color(0xbcd3e8);
  const pmrem = new THREE.PMREMGenerator(renderer);
  let environment = null;
  function lightRoom() {
    environment?.dispose();
    environment = pmrem.fromScene(new RoomEnvironment(), 0.04);
    scene.environment = environment.texture;
    dirty = true;
  }
  lightRoom();
  // Handys nehmen Seiten im Hintergrund den Grafikspeicher weg.
  listen(canvas, "webglcontextrestored", lightRoom);
  scene.environmentIntensity = 0.55;

  scene.add(new THREE.HemisphereLight(0xffffff, 0x5a5048, 1.6));
  const sun = new THREE.DirectionalLight(0xffffff, 1.4);
  sun.position.set(-20, 40, 25);
  scene.add(sun);

  const camera = new THREE.PerspectiveCamera(75, 1, 0.05, 500);
  camera.rotation.order = "YXZ";

  const sizes = new ResizeObserver(() => {
    const { clientWidth: w, clientHeight: h } = root;
    if (!w || !h) return;
    camera.aspect = w / h;
    camera.updateProjectionMatrix();
    renderer.setSize(w, h, false);
    dirty = true;
  });
  sizes.observe(root);

  /* ======================================================================
   Spielerzustand
   ====================================================================== */
  const player = {
    pos: new THREE.Vector3(), // Fußposition
    vel: new THREE.Vector3(),
    yaw: 0,
    pitch: 0,
    grounded: false,
    mode: "walk", // 'walk' | 'fly' | 'spectator'
    stepSmooth: 0, // optische Glättung beim Treppensteigen
    bodyHeight: CFG.height, // aktuelle Körperhöhe (Ducken)
    speedMul: 1, // Fluggeschwindigkeit (Mausrad)
  };
  const settings = { sens: 1, fov: 75 };

  /* ======================================================================
   Modell laden
   ====================================================================== */
  let model = null;
  // Zuordnung three.js-Objekt -> glTF-Knotenname.
  // Hinweis: parser.associations ist dafür unbrauchbar – GLTFLoader teilt bei mehrfach
  // verwendeten Meshes (z. B. Stühlen) ein Mapping-Objekt, wodurch alle Stühle denselben
  // Knotennamen bekämen.
  const nodeNames = new Map();
  let collider = null; // MeshBVH der begehbaren / blockierenden Geometrie
  let pickables = []; // sichtbare Meshes für das Anvisieren
  const meshToLeaf = new Map(); // Mesh -> Baum-Blatt
  let treeRoot = null;
  let home = start; // Startpunkt
  let killY = -40;

  // Ein fremdes Modell darf nichts aus dem Netz nachladen.
  const manager = new THREE.LoadingManager();
  manager.setURLModifier((url) => (/^(blob|data):/.test(url) ? url : "data:,"));
  const loader = new GLTFLoader(manager).setMeshoptDecoder(MeshoptDecoder);

  function fail(message) {
    $("loading").hidden = false;
    $("loadingText").textContent = message;
    $("spinner").hidden = true;
    root.classList.add("failed");
  }

  async function load() {
    const gltf = await loader.parseAsync(data, "");
    if (gone.signal.aborted) {
      disposeModel(gltf.scene);
      return;
    }
    const nodes = await gltf.parser.getDependencies("node");
    nodes.forEach((obj, i) => nodeNames.set(obj, gltf.parser.json.nodes[i].name || obj.name));
    model = gltf.scene;
    scene.add(model);
    model.updateMatrixWorld(true);

    const bounds = new THREE.Box3().setFromObject(model);
    if (bounds.isEmpty()) {
      fail("In dieser Datei ist nichts zu sehen.");
      return;
    }
    killY = bounds.min.y - 20;
    camera.far = Math.max(500, bounds.getSize(new THREE.Vector3()).length() * 3);
    camera.updateProjectionMatrix();

    // BVHs für schnelles Raycasting (Anvisieren)
    const seen = new Set();
    model.traverse((o) => {
      if (o.isMesh && !seen.has(o.geometry)) {
        seen.add(o.geometry);
        o.geometry.computeBoundsTree();
      }
    });

    buildTreeUI();
    rebuildCollider();
    home ??= findStart(collider, bounds, CFG);
    respawn();
    $("loading").hidden = true;
    root.classList.add("ready");
  }
  load().catch((err) => {
    if (gone.signal.aborted) return;
    console.error(err);
    const packed = /DRACOLoader|KTX2/.test(err?.message);
    fail(
      packed
        ? "Das Modell ist auf eine Art gepackt, die der Viewer nicht kennt. Bitte ohne Draco und KTX2 exportieren."
        : "Das Modell konnte nicht gelesen werden. Gebraucht wird eine .glb-Datei.",
    );
  });

  function disposeModel(object) {
    object.traverse((o) => {
      if (!o.isMesh) return;
      o.geometry.dispose();
      for (const material of [o.material].flat()) {
        for (const value of Object.values(material)) if (value?.isTexture) value.dispose();
        material.dispose();
      }
    });
  }

  /* ======================================================================
   Hilfsfunktionen Szene
   ====================================================================== */
  function isNodeObject(o) {
    return nodeNames.has(o);
  }
  function originalName(o) {
    return nodeNames.get(o) ?? o.name;
  }
  function isEffectivelyVisible(o) {
    for (let p = o; p; p = p.parent) if (!p.visible) return false;
    return true;
  }
  function isPassable(mesh) {
    const mats = Array.isArray(mesh.material) ? mesh.material : [mesh.material];
    if (mats.some((m) => m && PASSABLE_PATTERN.test(m.name))) return true;
    for (let p = mesh; p && p !== model; p = p.parent) {
      if (isNodeObject(p) && PASSABLE_PATTERN.test(originalName(p))) return true;
    }
    return false;
  }

  /* ======================================================================
   Kollisionsgeometrie (nur sichtbare, nicht passierbare Elemente)
   ====================================================================== */
  function rebuildCollider() {
    dirty = true;
    model.updateMatrixWorld(true);
    const chunks = [];
    let total = 0;
    const v = new THREE.Vector3();
    pickables = [];

    model.traverse((o) => {
      if (!o.isMesh || !isEffectivelyVisible(o)) return;
      pickables.push(o);
      if (isPassable(o)) return;
      const pos = o.geometry.attributes.position;
      const idx = o.geometry.index;
      const count = idx ? idx.count : pos.count;
      const arr = new Float32Array(count * 3);
      for (let i = 0; i < count; i++) {
        v.fromBufferAttribute(pos, idx ? idx.getX(i) : i).applyMatrix4(o.matrixWorld);
        arr[i * 3] = v.x;
        arr[i * 3 + 1] = v.y;
        arr[i * 3 + 2] = v.z;
      }
      chunks.push(arr);
      total += arr.length;
    });

    if (collider) collider.geometry.dispose();
    if (total === 0) {
      collider = null;
      return;
    }

    const merged = new Float32Array(total);
    let off = 0;
    for (const c of chunks) {
      merged.set(c, off);
      off += c.length;
    }
    const geom = new THREE.BufferGeometry();
    geom.setAttribute("position", new THREE.BufferAttribute(merged, 3));
    collider = new MeshBVH(geom);
  }

  let colliderTimer = 0;
  function scheduleColliderRebuild() {
    dirty = true;
    clearTimeout(colliderTimer);
    colliderTimer = setTimeout(rebuildCollider, 60);
  }

  /* ======================================================================
   Physik
   ====================================================================== */
  const _ray = new THREE.Ray(new THREE.Vector3(), new THREE.Vector3(0, -1, 0));

  function raycastDown(x, y, z, maxDist) {
    if (!collider) return null;
    _ray.origin.set(x, y, z);
    _ray.direction.set(0, -1, 0);
    const hit = collider.raycastFirst(_ray, THREE.DoubleSide, 0, maxDist);
    return hit && hit.distance <= maxDist ? hit.point.y : null;
  }

  function raycastUp(x, y, z, maxDist) {
    if (!collider) return null;
    _ray.origin.set(x, y, z);
    _ray.direction.set(0, 1, 0);
    const hit = collider.raycastFirst(_ray, THREE.DoubleSide, 0, maxDist);
    return hit && hit.distance <= maxDist ? hit.point.y : null;
  }

  // Freie Höhe über dem Spieler (inkl. kurzer Vorausschau in Laufrichtung)
  function probeHeadroom(p) {
    const base = p.pos.y + 1.0;
    const far = CFG.height - 1.0 + 0.05;
    let min = CFG.height + 0.05;
    const test = (x, z) => {
      const y = raycastUp(x, base, z, far);
      if (y !== null) min = Math.min(min, y - p.pos.y);
    };
    for (const [ox, oz] of FOOT_SAMPLES) test(p.pos.x + ox * CFG.radius, p.pos.z + oz * CFG.radius);
    const hs = Math.hypot(p.vel.x, p.vel.z);
    if (hs > 0.1) test(p.pos.x + (p.vel.x / hs) * 0.45, p.pos.z + (p.vel.z / hs) * 0.45);
    return min;
  }

  // Höchster Boden unter dem Fußabdruck, der maximal stepHeight über den Füßen liegt
  const FOOT_SAMPLES = [
    [0, 0],
    [0.7, 0],
    [-0.7, 0],
    [0, 0.7],
    [0, -0.7],
  ];
  function sampleGround(pos, maxDown) {
    const top = pos.y + CFG.stepHeight;
    const len = CFG.stepHeight + maxDown;
    let best = null;
    for (const [ox, oz] of FOOT_SAMPLES) {
      const y = raycastDown(pos.x + ox * CFG.radius, top, pos.z + oz * CFG.radius, len);
      if (y !== null && (best === null || y > best)) best = y;
    }
    return best;
  }

  const _seg = new THREE.Line3();
  const _segStart0 = new THREE.Vector3();
  const _box = new THREE.Box3();
  const _triPt = new THREE.Vector3();
  const _capPt = new THREE.Vector3();
  const _dir = new THREE.Vector3();

  /**
   * Schiebt die Kapsel aus der Geometrie heraus.
   * Im Gehmodus beginnt die Kapsel erst oberhalb der Stufenhöhe – Stufen werden
   * über die Boden-Raycasts erklommen, nur höhere Hindernisse blockieren.
   * Rückgabe: true, wenn oben (Decke) angestoßen wurde.
   */
  function resolveCollisions(pos, walkMode) {
    if (!collider) return false;
    const r = CFG.radius;
    const bottom = walkMode ? CFG.stepHeight + r : r;
    const top = (walkMode ? player.bodyHeight : CFG.height) - r;
    _seg.start.set(pos.x, pos.y + bottom, pos.z);
    _seg.end.set(pos.x, pos.y + top, pos.z);
    _segStart0.copy(_seg.start);
    let hitCeiling = false;

    for (let iter = 0; iter < 3; iter++) {
      let any = false;
      _box.makeEmpty();
      _box.expandByPoint(_seg.start);
      _box.expandByPoint(_seg.end);
      _box.min.addScalar(-r);
      _box.max.addScalar(r);

      collider.shapecast({
        intersectsBounds: (b) => b.intersectsBox(_box),
        intersectsTriangle: (tri) => {
          const d = tri.closestPointToSegment(_seg, _triPt, _capPt);
          if (d >= r) return false;
          const depth = r - d;
          if (d > 1e-6) _dir.subVectors(_capPt, _triPt).divideScalar(d);
          else {
            tri.getNormal(_dir);
          }

          if (walkMode) {
            const h = Math.hypot(_dir.x, _dir.z);
            if (h < 0.35) {
              // (fast) senkrechter Kontakt: Decke oder Boden
              if (_dir.y < 0 && !player.grounded) {
                _seg.start.y -= depth;
                _seg.end.y -= depth;
                hitCeiling = true;
                any = true;
              }
              return false;
            }
            const push = Math.min(depth / h, r);
            _dir.set(_dir.x / h, 0, _dir.z / h);
            _seg.start.addScaledVector(_dir, push);
            _seg.end.addScaledVector(_dir, push);
          } else {
            _seg.start.addScaledVector(_dir, depth);
            _seg.end.addScaledVector(_dir, depth);
            if (_dir.y < -0.7) hitCeiling = true;
          }
          any = true;
          return false;
        },
      });
      if (!any) break;
    }

    pos.x += _seg.start.x - _segStart0.x;
    pos.y += _seg.start.y - _segStart0.y;
    pos.z += _seg.start.z - _segStart0.z;
    return hitCeiling;
  }

  /* ======================================================================
   Eingabe
   ====================================================================== */
  const keys = new Set();
  let locked = false;
  let lastSpace = 0;
  const touch = { x: 0, y: 0, up: false, down: false }; // Steuerkreis und Knöpfe
  // Manche Fenster geben die Maus nicht her. Dann sieht man sich mit gedrückter Taste um.
  const dragging = () => root.classList.contains("drag");
  const running = () => locked || dragging() || root.classList.contains("touch");

  listen($("start"), "click", requestLock);
  listen(canvas, "click", () => {
    if (!running()) requestLock();
  });

  function requestLock() {
    if (locked || !model) return;
    const p = canvas.requestPointerLock({ unadjustedMovement: true });
    if (p && p.catch) {
      p.catch(() => {
        const p2 = canvas.requestPointerLock();
        if (p2 && p2.catch) p2.catch(useDrag);
      });
    }
  }

  function useDrag(err) {
    // Kurz nach Esc lehnt der Browser nur vorübergehend ab.
    if (gone.signal.aborted || locked || performance.now() - unlockedAt < 2000) return;
    console.warn(err);
    root.classList.add("drag");
    toast("Mit gedrückter Maustaste umsehen, mit W A S D bewegen");
  }

  let unlockedAt = -Infinity;
  listen(document, "pointerlockchange", () => {
    locked = document.pointerLockElement === canvas;
    root.classList.toggle("locked", locked);
    if (!locked) {
      keys.clear();
      unlockedAt = performance.now();
      showTarget(null);
    }
  });

  listen(document, "mousemove", (e) => {
    if (!locked) return;
    turn(e.movementX, e.movementY, 0.0022);
  });

  listen(
    document,
    "wheel",
    (e) => {
      if (!locked && !(dragging() && e.target === canvas)) return;
      setSpeed(player.speedMul * (e.deltaY > 0 ? 1 / 1.15 : 1.15));
      if (player.mode !== "walk") toast(`Fluggeschwindigkeit ×${player.speedMul.toFixed(2)}`);
    },
    { passive: true },
  );

  listen(document, "keydown", (e) => {
    // Auch ein iPad kann eine Tastatur haben. In Feldern bleibt sie zum Tippen.
    if (
      !locked &&
      (!running() ||
        root.classList.contains("panel-open") ||
        e.target.closest?.("input, textarea, select, dialog"))
    )
      return;
    if (e.code === "Space") {
      e.preventDefault();
      if (!e.repeat) {
        const now = performance.now();
        if (player.mode !== "spectator" && now - lastSpace < CFG.doubleTapMs) {
          setMode(player.mode === "fly" ? "walk" : "fly");
          lastSpace = 0;
        } else {
          lastSpace = now;
        }
      }
    }
    if (!e.repeat) {
      switch (e.code) {
        case "KeyV":
          setMode(player.mode === "spectator" ? "fly" : "spectator");
          break;
        case "KeyR":
          respawn();
          break;
        case "KeyH":
          hideTargeted();
          break;
      }
    }
    keys.add(e.code);
  });
  listen(document, "keyup", (e) => keys.delete(e.code));
  listen(window, "blur", () => keys.clear());

  const down = (...codes) => codes.some((c) => keys.has(c));

  function turn(dx, dy, perPixel) {
    const k = perPixel * settings.sens;
    const lim = Math.PI / 2 - 0.01;
    player.yaw -= dx * k;
    player.pitch = Math.max(-lim, Math.min(lim, player.pitch - dy * k));
  }

  function setSpeed(value) {
    player.speedMul = Math.max(0.1, Math.min(12, value));
    $("speed").value = Math.log2(player.speedMul);
    $("speedVal").textContent = "×" + player.speedMul.toFixed(1);
    dirty = true;
  }
  listen($("speed"), "input", (e) => setSpeed(2 ** +e.target.value));

  /* ======================================================================
   Finger: links laufen, sonst wischen zum Umsehen, antippen zum Auswählen
   ====================================================================== */
  const coarse = window.matchMedia(COARSE);
  root.classList.toggle("touch", coarse.matches);
  listen(coarse, "change", () => {
    root.classList.toggle("touch", coarse.matches);
    stopTouch();
  });
  // Notebooks mit Touchscreen wechseln beim ersten Fingertipp.
  listen(
    root,
    "pointerdown",
    (e) => {
      if (e.pointerType === "touch") root.classList.add("touch");
      else if (e.pointerType === "mouse" && !coarse.matches) root.classList.remove("touch");
    },
    { capture: true },
  );

  const STICK_RADIUS = 50;
  let stickId = null;
  let look = null; // der Finger, der umsieht

  function moveStick(e) {
    const box = $("stick").getBoundingClientRect();
    let x = (e.clientX - box.left - box.width / 2) / STICK_RADIUS;
    let y = (e.clientY - box.top - box.height / 2) / STICK_RADIUS;
    const length = Math.hypot(x, y);
    if (length > 1) {
      x /= length;
      y /= length;
    }
    $("knob").style.transform = `translate(${x * STICK_RADIUS}px, ${y * STICK_RADIUS}px)`;
    const still = length < 0.12; // ein ruhender Daumen zittert
    touch.x = still ? 0 : x;
    touch.y = still ? 0 : -y;
  }
  function releaseStick() {
    stickId = null;
    touch.x = touch.y = 0;
    $("knob").style.transform = "";
  }
  function stopTouch() {
    releaseStick();
    look = null;
    touch.up = touch.down = false;
  }
  listen($("stick"), "pointerdown", (e) => {
    if (stickId !== null) return;
    stickId = e.pointerId;
    $("stick").setPointerCapture(e.pointerId);
    moveStick(e);
  });
  listen($("stick"), "pointermove", (e) => {
    if (e.pointerId === stickId) moveStick(e);
  });
  for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) {
    listen($("stick"), type, (e) => {
      if (e.pointerId === stickId) releaseStick();
    });
  }

  listen(canvas, "pointerdown", (e) => {
    if (look || (e.pointerType === "mouse" && (!dragging() || e.button !== 0))) return;
    look = { id: e.pointerId, x: e.clientX, y: e.clientY, way: 0, since: e.timeStamp };
    canvas.setPointerCapture(e.pointerId);
  });
  listen(canvas, "pointermove", (e) => {
    if (e.pointerId !== look?.id) return;
    const dx = e.clientX - look.x,
      dy = e.clientY - look.y;
    look.x = e.clientX;
    look.y = e.clientY;
    look.way += Math.hypot(dx, dy);
    // Der Finger zeigt, wohin man schaut. Eine gezogene Maus zieht dagegen das Bild.
    const way = e.pointerType === "mouse" ? -1 : 1;
    turn(way * dx, way * dy, 0.0042);
  });
  listen(canvas, "pointerup", (e) => {
    if (e.pointerId !== look?.id) return;
    const tapped = look.way < 10 && e.timeStamp - look.since < 350;
    look = null;
    if (tapped && model) selectAt(e.clientX, e.clientY);
  });
  listen(canvas, "pointercancel", (e) => {
    if (e.pointerId === look?.id) look = null;
  });

  for (const [id, key] of [
    ["up", "up"],
    ["down", "down"],
  ]) {
    listen($(id), "pointerdown", (e) => {
      $(id).setPointerCapture(e.pointerId);
      touch[key] = true;
    });
    for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) {
      listen($(id), type, () => {
        touch[key] = false;
      });
    }
  }
  listen(root, "contextmenu", (e) => e.preventDefault()); // langes Drücken
  listen(document, "visibilitychange", () => {
    if (document.hidden) stopTouch();
  });

  function openPanel(open) {
    root.classList.toggle("panel-open", open);
    $("menu").setAttribute("aria-expanded", open);
    stopTouch();
  }
  listen($("menu"), "click", () => openPanel(!root.classList.contains("panel-open")));
  listen($("closePanel"), "click", () => openPanel(false));
  listen($("nextMode"), "click", () => {
    setMode({ walk: "fly", fly: "spectator", spectator: "walk" }[player.mode]);
  });
  listen($("hide"), "click", hideTargeted);

  /* ======================================================================
   Modi
   ====================================================================== */
  const MODE_LABEL = { walk: "Gehen", fly: "Fliegen", spectator: "Durch Wände" };

  function setMode(mode) {
    if (player.mode === mode) return;
    player.mode = mode;
    player.grounded = false;
    if (mode !== "walk") {
      player.vel.y = 0;
      player.bodyHeight = CFG.height;
    }
    showMode();
    toast(mode === "spectator" ? "Durch Wände fliegen" : MODE_LABEL[mode]);
  }

  function showMode() {
    for (const b of $("modeButtons").children) {
      b.setAttribute("aria-pressed", b.dataset.mode === player.mode);
    }
    const walking = player.mode === "walk";
    $("nextMode").textContent = MODE_LABEL[player.mode];
    $("up").textContent = walking ? "Springen" : "Hoch";
    $("down").textContent = walking ? "Ducken" : "Runter";
    dirty = true;
  }
  for (const b of $("modeButtons").children) listen(b, "click", () => setMode(b.dataset.mode));
  showMode();

  function respawn() {
    if (!home) return;
    const mode = home.mode ?? "walk";
    if (player.mode !== mode) setMode(mode);
    player.pos.set(home.x, home.y, home.z);
    if (mode === "walk") player.pos.y = raycastDown(home.x, home.y + 0.5, home.z, 3) ?? home.y;
    player.vel.set(0, 0, 0);
    player.yaw = home.yaw;
    player.pitch = home.pitch;
    player.stepSmooth = 0;
    player.grounded = false;
    dirty = true;
  }
  listen($("respawn"), "click", respawn);
  listen($("setStart"), "click", () => {
    const { pos, yaw, pitch, mode } = player;
    home = { x: pos.x, y: pos.y, z: pos.z, yaw, pitch, mode };
    onStart(home);
    toast("Startpunkt gemerkt");
  });

  /* ======================================================================
   Update
   ====================================================================== */
  const _fwd = new THREE.Vector3();
  const _right = new THREE.Vector3();
  const _wish = new THREE.Vector3();

  function update(dt) {
    const p = player;

    // Bewegungswunsch relativ zur Blickrichtung (horizontal)
    _fwd.set(-Math.sin(p.yaw), 0, -Math.cos(p.yaw));
    _right.set(Math.cos(p.yaw), 0, -Math.sin(p.yaw));
    const f = touch.y + (down("KeyW", "ArrowUp") ? 1 : 0) - (down("KeyS", "ArrowDown") ? 1 : 0);
    const s = touch.x + (down("KeyD", "ArrowRight") ? 1 : 0) - (down("KeyA", "ArrowLeft") ? 1 : 0);
    _wish.set(0, 0, 0).addScaledVector(_fwd, f).addScaledVector(_right, s);
    if (_wish.lengthSq() > 1) _wish.normalize();

    const flying = p.mode !== "walk";
    // Steuerkreis ganz außen heißt rennen.
    const shift =
      down("ShiftLeft", "ShiftRight") || (flying ? touch.down : Math.hypot(touch.x, touch.y) > 0.98);
    const space = down("Space") || touch.up;

    if (p.mode === "spectator") {
      const sp = CFG.spectatorSpeed * p.speedMul;
      const vy = (space ? 1 : 0) - (shift ? 1 : 0);
      const a = 1 - Math.exp(-CFG.accelFly * dt);
      p.vel.x += (_wish.x * sp - p.vel.x) * a;
      p.vel.z += (_wish.z * sp - p.vel.z) * a;
      p.vel.y += (vy * sp - p.vel.y) * a;
      p.pos.addScaledVector(p.vel, dt);
      return;
    }

    if (p.mode === "fly") {
      const sp = CFG.flySpeed * p.speedMul;
      const vy = (space ? 1 : 0) - (shift ? 1 : 0);
      const a = 1 - Math.exp(-CFG.accelFly * dt);
      p.vel.x += (_wish.x * sp - p.vel.x) * a;
      p.vel.z += (_wish.z * sp - p.vel.z) * a;
      p.vel.y += (vy * sp - p.vel.y) * a;

      const steps = Math.min(10, Math.max(1, Math.ceil((p.vel.length() * dt) / (CFG.radius * 0.5))));
      const h = dt / steps;
      for (let i = 0; i < steps; i++) {
        p.pos.addScaledVector(p.vel, h);
        resolveCollisions(p.pos, false);
      }
      // Landen: beim Sinken auf dem Boden aufsetzen -> Gehmodus
      if (shift || p.vel.y < -0.5) {
        const gy = raycastDown(p.pos.x, p.pos.y + 0.3, p.pos.z, 0.4);
        if (gy !== null && p.pos.y - gy < 0.06) {
          p.pos.y = gy;
          setMode("walk");
          p.grounded = true;
        }
      }
      return;
    }

    // ---------- Gehen ----------
    // Automatisch ducken bei niedriger Decke, C = manuell ducken
    let targetH = Math.min(CFG.height, probeHeadroom(p) - 0.03);
    if (down("KeyC") || touch.down) targetH = Math.min(targetH, CFG.crouchHeight);
    targetH = Math.max(targetH, CFG.crouchHeight);
    if (targetH < p.bodyHeight) p.bodyHeight = targetH;
    else p.bodyHeight += (targetH - p.bodyHeight) * (1 - Math.exp(-8 * dt));

    const crouched = p.bodyHeight < CFG.height - 0.25;
    const speed = crouched ? CFG.walkSpeed * 0.7 : shift ? CFG.sprintSpeed : CFG.walkSpeed;
    const a = 1 - Math.exp(-(p.grounded ? CFG.accelGround : CFG.accelAir) * dt);
    p.vel.x += (_wish.x * speed - p.vel.x) * a;
    p.vel.z += (_wish.z * speed - p.vel.z) * a;

    if (space && p.grounded) {
      p.vel.y = CFG.jumpSpeed;
      p.grounded = false;
    }

    const steps = Math.min(12, Math.max(1, Math.ceil((p.vel.length() * dt) / (CFG.radius * 0.5))));
    const h = dt / steps;
    for (let i = 0; i < steps; i++) {
      if (!p.grounded) p.vel.y = Math.max(p.vel.y - CFG.gravity * h, -50);

      p.pos.x += p.vel.x * h;
      p.pos.z += p.vel.z * h;
      p.pos.y += p.vel.y * h;

      if (resolveCollisions(p.pos, true) && p.vel.y > 0) p.vel.y = 0;

      if (p.vel.y <= 0) {
        const maxDown = p.grounded ? CFG.stepDown : 0.02;
        const gy = sampleGround(p.pos, maxDown);
        if (gy !== null && gy >= p.pos.y - maxDown) {
          if (p.grounded) p.stepSmooth -= gy - p.pos.y; // Treppe: Kamera weich nachziehen
          p.pos.y = gy;
          p.vel.y = 0;
          p.grounded = true;
        } else {
          p.grounded = false;
        }
      } else {
        p.grounded = false;
      }
    }

    if (p.pos.y < killY) {
      toast("Ins Leere gefallen – zurück zum Startpunkt");
      respawn();
    }
  }

  /* ======================================================================
   Anvisieren
   ====================================================================== */
  const raycaster = new THREE.Raycaster();
  raycaster.firstHitOnly = true;
  raycaster.far = 60;
  let targetLeaf = null;
  let lastPick = 0;

  function showTarget(leaf) {
    targetLeaf = leaf;
    $("target").textContent = leaf ? leaf.path : "";
    $("picked").hidden = !leaf;
  }
  function leafAt(x, y) {
    raycaster.setFromCamera({ x, y }, camera);
    const hits = raycaster.intersectObjects(pickables, false);
    return hits.length ? meshToLeaf.get(hits[0].object) || null : null;
  }
  function updateTarget(now) {
    if (now - lastPick < 100) return;
    lastPick = now;
    showTarget(leafAt(0, 0));
  }
  function selectAt(clientX, clientY) {
    const box = canvas.getBoundingClientRect();
    showTarget(
      leafAt((2 * (clientX - box.left)) / box.width - 1, 1 - (2 * (clientY - box.top)) / box.height),
    );
  }

  function hideTargeted() {
    if (!targetLeaf) return;
    setLeafVisible(targetLeaf, false);
    toast(`„${targetLeaf.label}“ ausgeblendet`);
    showTarget(null);
    lastPick = 0;
    refreshTree();
    scheduleColliderRebuild();
  }

  /* ======================================================================
   Ebenen-Baum
   ====================================================================== */
  const PRETTY = [
    [/Baukoerper/g, "Baukörper"],
    [/Buehn/g, "Bühn"],
    [/Tribuen/g, "Tribün"],
    [/ueck/g, "ück"],
    [/haeng/g, "häng"],
    [/laend/g, "länd"],
    [/_/g, " "],
  ];
  function prettify(name) {
    let s = name || "(ohne Namen)";
    for (const [re, rep] of PRETTY) s = s.replace(re, rep);
    return s;
  }

  const SEAT_RE = /^R(\d+)_P(\d+)$/;

  function makeNode(label, extra = {}) {
    return { label, children: [], obj: null, parent: null, ...extra };
  }

  function buildNode(obj) {
    const name = originalName(obj);
    let kids = obj.children.filter(isNodeObject);
    // "Wand_links" > "Wand_links": doppelte Ebene zusammenfassen
    while (kids.length === 1 && originalName(kids[0]) === name) {
      obj = kids[0];
      kids = obj.children.filter(isNodeObject);
    }
    const seat = SEAT_RE.exec(name);
    const node = makeNode(seat ? `Platz ${+seat[2]}` : prettify(name));
    if (kids.length === 0) {
      node.obj = obj;
      return node;
    }
    if (kids.length >= 10 && kids.filter((k) => SEAT_RE.test(originalName(k))).length >= kids.length * 0.8) {
      // Sitzplätze nach Reihen gruppieren
      const rows = new Map();
      const rest = [];
      for (const k of kids) {
        const m = SEAT_RE.exec(originalName(k));
        if (!m) {
          rest.push(k);
          continue;
        }
        const r = +m[1];
        if (!rows.has(r)) rows.set(r, []);
        rows.get(r).push([+m[2], k]);
      }
      for (const r of [...rows.keys()].sort((a, b) => a - b)) {
        const rowNode = makeNode(`Reihe ${r}`);
        for (const [, k] of rows.get(r).sort((a, b) => a[0] - b[0])) addChild(rowNode, buildNode(k));
        addChild(node, rowNode);
      }
      for (const k of rest) addChild(node, buildNode(k));
    } else {
      for (const k of kids) addChild(node, buildNode(k));
    }
    return node;
  }
  function addChild(parent, child) {
    child.parent = parent;
    parent.children.push(child);
  }

  function leavesOf(node, out = []) {
    if (node.obj) out.push(node);
    for (const c of node.children) leavesOf(c, out);
    return out;
  }

  function setLeafVisible(leaf, v) {
    leaf.obj.visible = v;
  }

  function buildTreeUI() {
    treeRoot = makeNode("root");
    for (const c of model.children.filter(isNodeObject)) addChild(treeRoot, buildNode(c));

    // Pfad-Beschriftungen + Mesh-Zuordnung für Blätter
    for (const leaf of leavesOf(treeRoot)) {
      const parts = [];
      for (let n = leaf; n && n !== treeRoot; n = n.parent) parts.unshift(n.label);
      leaf.path = parts.join(" › ");
      leaf.obj.traverse((o) => {
        if (o.isMesh) meshToLeaf.set(o, leaf);
      });
    }

    const rootUl = document.createElement("ul");
    for (const c of treeRoot.children) rootUl.appendChild(renderNode(c));
    $("tree").appendChild(rootUl);
    refreshTree();
  }

  function renderNode(node) {
    const li = document.createElement("li");
    const row = document.createElement(node.children.length ? "div" : "label");
    row.className = "mv-item";

    const caret = document.createElement(node.children.length ? "button" : "span");
    caret.className = "caret";
    if (node.children.length) {
      caret.type = "button";
      caret.setAttribute("aria-expanded", "false");
      caret.setAttribute("aria-label", `${node.label} aufklappen`);
    }

    const cb = document.createElement("input");
    cb.type = "checkbox";
    cb.setAttribute("aria-label", node.label);
    cb.addEventListener("change", () => {
      for (const leaf of leavesOf(node)) setLeafVisible(leaf, cb.checked);
      refreshTree();
      scheduleColliderRebuild();
    });

    const label = document.createElement("span");
    label.className = "label";
    label.textContent = node.label;
    label.title = node.label;

    row.append(caret, cb, label);
    if (node.children.length) {
      const count = document.createElement("span");
      count.className = "count";
      row.appendChild(count);
      node.countEl = count;
    }
    li.appendChild(row);
    node.li = li;
    node.cb = cb;

    if (node.children.length) {
      li.classList.add("collapsed");
      const toggle = () => {
        li.classList.toggle("collapsed");
        caret.setAttribute("aria-expanded", !li.classList.contains("collapsed"));
      };
      caret.addEventListener("click", toggle);
      label.addEventListener("click", toggle);
      const ul = document.createElement("ul");
      for (const c of node.children) ul.appendChild(renderNode(c));
      li.appendChild(ul);
    }
    return li;
  }

  // Checkbox-Zustände (inkl. "teilweise") aus der Sichtbarkeit der Blätter ableiten
  function refreshTree(node = treeRoot) {
    if (node.obj) {
      if (node.cb) node.cb.checked = node.obj.visible;
      return [node.obj.visible ? 1 : 0, 1];
    }
    let vis = 0,
      tot = 0;
    for (const c of node.children) {
      const [v, t] = refreshTree(c);
      vis += v;
      tot += t;
    }
    if (node.cb) {
      node.cb.checked = vis === tot && tot > 0;
      node.cb.indeterminate = vis > 0 && vis < tot;
      if (node.countEl) node.countEl.textContent = vis === tot ? `${tot}` : `${vis}/${tot}`;
    }
    return [vis, tot];
  }

  function setAll(v) {
    if (!treeRoot) return;
    for (const leaf of leavesOf(treeRoot)) setLeafVisible(leaf, v);
    refreshTree();
    scheduleColliderRebuild();
  }
  listen($("btnAllOn"), "click", () => setAll(true));
  listen($("btnAllOff"), "click", () => setAll(false));

  // Filter: zeigt passende Einträge samt Eltern
  listen($("treeFilter"), "input", (e) => {
    const q = e.target.value.trim().toLowerCase();
    const walk = (node) => {
      let match = !q || node.label.toLowerCase().includes(q);
      let childMatch = false;
      for (const c of node.children) childMatch = walk(c) || childMatch;
      if (node.li) {
        node.li.style.display = match || childMatch ? "" : "none";
        if (q && childMatch) node.li.classList.remove("collapsed");
      }
      // passende Gruppe zeigt alle Kinder
      if (match && q) for (const l of node.children) showSubtree(l);
      return match || childMatch;
    };
    const showSubtree = (n) => {
      if (n.li) n.li.style.display = "";
      n.children.forEach(showSubtree);
    };
    if (treeRoot) walk(treeRoot);
  });

  /* ======================================================================
   Einstellungen
   ====================================================================== */
  const sens = $("sens"),
    fov = $("fov");
  function applySettings() {
    settings.sens = +sens.value;
    settings.fov = +fov.value;
    $("sensVal").textContent = settings.sens.toFixed(1);
    $("fovVal").textContent = settings.fov + "°";
    camera.fov = settings.fov;
    camera.updateProjectionMatrix();
    dirty = true;
    try {
      localStorage.setItem("model-viewer", JSON.stringify(settings));
    } catch {}
  }
  try {
    const s = JSON.parse(localStorage.getItem("model-viewer") || "{}");
    if (s.sens) sens.value = s.sens;
    if (s.fov) fov.value = s.fov;
  } catch {}
  listen(sens, "input", applySettings);
  listen(fov, "input", applySettings);
  applySettings();

  /* ======================================================================
   Toast / HUD
   ====================================================================== */
  let toastTimer = 0;
  function toast(msg) {
    const t = $("toast");
    t.textContent = msg;
    t.classList.add("show");
    clearTimeout(toastTimer);
    toastTimer = setTimeout(() => t.classList.remove("show"), 1600);
  }

  function updateHud() {
    const p = player;
    $("hudMode").textContent = MODE_LABEL[p.mode];
    const info = `x ${p.pos.x.toFixed(1)}  y ${p.pos.y.toFixed(1)}  z ${p.pos.z.toFixed(1)}`;
    $("hudInfo").textContent = p.mode === "walk" ? info : `${info}  ·  ×${p.speedMul.toFixed(2)}`;
  }

  /* ======================================================================
   Hauptschleife
   ====================================================================== */
  const clock = new THREE.Clock();
  let hudTick = 0;
  const lastPos = new THREE.Vector3();
  const lastRot = new THREE.Euler();

  renderer.setAnimationLoop(() => {
    const dt = Math.min(clock.getDelta(), 0.05);
    if (!model) return;
    update(dt);

    player.stepSmooth *= Math.exp(-14 * dt);
    if (Math.abs(player.stepSmooth) < 1e-4) player.stepSmooth = 0;
    const eye = player.mode === "walk" ? player.bodyHeight - (CFG.height - CFG.eye) : CFG.eye;
    camera.position.set(player.pos.x, player.pos.y + eye + player.stepSmooth, player.pos.z);
    camera.rotation.set(player.pitch, player.yaw, 0);

    const now = performance.now();
    if (locked) updateTarget(now);
    const moved = lastPos.distanceToSquared(camera.position) > 1e-8 || !lastRot.equals(camera.rotation);
    if (!moved && !dirty) return; // Stillstand schont den Akku
    lastPos.copy(camera.position);
    lastRot.copy(camera.rotation);
    dirty = false;
    if (now - hudTick > 100) {
      hudTick = now;
      updateHud();
    }
    renderer.render(scene, camera);
  });

  return () => {
    gone.abort();
    clearTimeout(colliderTimer);
    clearTimeout(toastTimer);
    sizes.disconnect();
    renderer.setAnimationLoop(null);
    if (locked) document.exitPointerLock();
    if (model) disposeModel(model);
    collider?.geometry.dispose();
    environment.dispose();
    pmrem.dispose();
    renderer.dispose();
    renderer.forceContextLoss(); // Browser erlauben nur wenige gleichzeitig
    root.remove();
  };
}
