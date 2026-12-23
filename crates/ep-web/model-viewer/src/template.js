export const TEMPLATE = `
<canvas data-id="view" aria-label="3D-Modell"></canvas>
<div class="mv-loading" data-id="loading" role="status">
  <div class="mv-spinner" data-id="spinner"></div>
  <p data-id="loadingText">Modell wird geöffnet …</p>
</div>
<button type="button" class="mv-start" data-id="start"><span><b>Klicken zum Erkunden</b>Esc gibt die Maus wieder frei</span></button>
<div class="mv-hud">
  <div class="mv-crosshair"></div>
  <div class="mv-badge"><b data-id="hudMode"></b><span data-id="hudInfo"></span></div>
</div>
<div class="mv-picked" data-id="picked" hidden><span data-id="target"></span><button type="button" data-id="hide">Ausblenden</button></div>
<div class="mv-toast" data-id="toast" role="status"></div>
<div class="mv-touch">
  <div class="mv-stick" data-id="stick"><div data-id="knob"></div></div>
  <div class="mv-moves"><button type="button" data-id="up"></button><button type="button" data-id="down"></button></div>
</div>
<div class="mv-top"><button type="button" data-id="menu" aria-expanded="false">Menü</button><button type="button" data-id="nextMode" title="Fortbewegung wechseln"></button></div>
<aside class="mv-panel" aria-label="Ansicht einstellen">
  <button type="button" class="mv-close" data-id="closePanel">Schließen</button>
  <section>
    <h3>Fortbewegung</h3>
    <div class="mv-row" data-id="modeButtons"><button type="button" data-mode="walk">Gehen</button><button type="button" data-mode="fly">Fliegen</button><button type="button" data-mode="spectator">Durch Wände</button></div>
    <div class="mv-row"><button type="button" data-id="respawn">Zum Startpunkt</button><button type="button" data-id="setStart">Hier starten</button></div>
  </section>
  <section>
    <h3>Ebenen und Elemente</h3>
    <div class="mv-row"><button type="button" data-id="btnAllOn">Alle ein</button><button type="button" data-id="btnAllOff">Alle aus</button></div>
    <input type="search" data-id="treeFilter" placeholder="Element suchen" aria-label="Element suchen">
    <div class="mv-tree" data-id="tree"></div>
  </section>
  <section>
    <h3>Einstellungen</h3>
    <label>Empfindlichkeit beim Umsehen <output data-id="sensVal"></output><input type="range" data-id="sens" min="0.2" max="3" step="0.1" value="1"></label>
    <label>Sichtfeld <output data-id="fovVal"></output><input type="range" data-id="fov" min="50" max="110" step="1" value="75"></label>
    <label>Fluggeschwindigkeit <output data-id="speedVal">×1.0</output><input type="range" data-id="speed" min="-3.3" max="3.58" step="0.01" value="0"></label>
  </section>
  <section>
    <h3>Steuerung</h3>
    <dl class="mv-help mv-mouse">
      <dt>W A S D</dt><dd>Bewegen</dd><dt>Maus</dt><dd>Umsehen</dd><dt>Umschalt</dt><dd>Rennen, im Flug runter</dd>
      <dt>Leertaste</dt><dd>Springen, im Flug hoch</dd><dt>2× Leertaste</dt><dd>Fliegen an und aus</dd><dt>C</dt><dd>Ducken</dd>
      <dt>V</dt><dd>Durch Wände an und aus</dd><dt>Mausrad</dt><dd>Fluggeschwindigkeit</dd><dt>H</dt><dd>Element ausblenden</dd>
      <dt>R</dt><dd>Zum Startpunkt</dd><dt>Esc</dt><dd>Maus freigeben</dd>
    </dl>
    <dl class="mv-help mv-finger">
      <dt>Kreis links</dt><dd>Bewegen, ganz außen rennen</dd><dt>Wischen</dt><dd>Umsehen</dd><dt>Antippen</dt><dd>Element auswählen</dd>
    </dl>
  </section>
</aside>`;
