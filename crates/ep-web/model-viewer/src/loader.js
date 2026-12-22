import * as THREE from "three";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";
import { MeshoptDecoder } from "three/addons/libs/meshopt_decoder.module.js";

/** Liest .glb-Dateien. Ein fremdes Modell darf nichts aus dem Netz nachladen. */
export function createLoader() {
  const manager = new THREE.LoadingManager();
  manager.setURLModifier((url) => (/^(blob|data):/.test(url) ? url : "data:,"));
  return new GLTFLoader(manager).setMeshoptDecoder(MeshoptDecoder);
}

export function disposeMaterials(mesh) {
  for (const material of [mesh.material].flat()) {
    for (const value of Object.values(material)) if (value?.isTexture) value.dispose();
    material.dispose();
  }
}

export function disposeModel(object) {
  object.traverse((o) => {
    if (!o.isMesh) return;
    o.geometry.dispose();
    disposeMaterials(o);
  });
}
