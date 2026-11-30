"use strict";

const invoke = window.__TAURI__.core.invoke;
const byId = (id) => document.getElementById(id);
const status = byId("status");
const toggle = byId("toggle");
const microphone = byId("microphone");
const threshold = byId("threshold");
const release = byId("release");
const repeat = byId("repeat");
const trayMinimize = byId("tray-minimize");
const trayClose = byId("tray-close");
const outputKey = byId("output-key");
const toggleKey = byId("toggle-key");
const level = byId("level");
const levelValue = level.firstChild;
const meter = document.querySelector(".meter");
const errors = byId("errors");
const bars = Array.from({ length: 48 }, () => document.createElement("span"));
byId("meter-bars").append(...bars);

let snapshot;
let commands = Promise.resolve();
let commandError = "";

function send(type, fields = {}) {
  commands = commands.then(async () => {
    try {
      await invoke("control", { action: { type, ...fields } });
      commandError = "";
    } catch (error) {
      commandError = String(error);
      showErrors(snapshot?.errors ?? []);
    }
  });
}

function showErrors(messages) {
  const text = [...messages, commandError].filter(Boolean).join("\n");
  if (errors.textContent !== text) errors.textContent = text;
  errors.hidden = !text;
}

function render(state) {
  const previous = snapshot;
  snapshot = state;
  const [label, mode] = state.held
    ? ["Кнопка удерживается", "held"]
    : !state.enabled ? ["PTT выключен", "off"]
    : state.audioOk ? ["PTT включён · ожидание сигнала", "active"]
    : ["Нет сигнала микрофона", "warning"];
  if (status.textContent !== label) status.textContent = label;
  status.dataset.state = mode;
  toggle.textContent = state.enabled ? "Выключить PTT" : "Включить PTT";
  toggle.setAttribute("aria-pressed", String(state.enabled));
  toggle.disabled = Boolean(state.capture);

  const position = (value) => Math.max(0, Math.min(1, (value + 80) / 80));
  const target = position(state.threshold);
  const amplitude = position(state.level);
  meter.style.setProperty("--threshold", `${target * 100}%`);
  levelValue.data = `${state.level.toFixed(1).replace("-", "−")} `;
  level.dataset.over = String(state.audioOk && state.level >= state.threshold);
  bars.forEach((bar, index) => {
    const fraction = (index + 1) / bars.length;
    bar.className = fraction > amplitude ? "" : fraction >= target ? "over" : "lit";
  });

  if (JSON.stringify(previous?.microphones) !== JSON.stringify(state.microphones)) {
    microphone.replaceChildren(...state.microphones.map(({ id, name }) => new Option(name, id)));
  }
  microphone.value = state.microphone;
  if (document.activeElement !== threshold) threshold.value = state.threshold;
  if (document.activeElement !== release) release.value = state.releaseMs;
  byId("threshold-value").value = `${Number(threshold.value).toFixed(1)} dBFS`;
  byId("release-value").value = `${release.value} мс`;
  repeat.checked = state.repeatKeyboard;
  outputKey.textContent = state.capture === "output" ? "Ожидание…" : state.outputName;
  toggleKey.textContent = state.capture === "toggle" ? "Ожидание…" : state.toggleName;
  outputKey.disabled = toggleKey.disabled = Boolean(state.capture);
  byId("capture-hint").hidden = !state.capture;
  trayMinimize.checked = state.trayOnMinimize;
  trayClose.checked = state.trayOnClose;
  trayMinimize.disabled = trayClose.disabled = !state.trayAvailable;
  for (const control of [microphone, byId("refresh"), byId("reconnect"), threshold, release, repeat]) {
    control.disabled = false;
  }
  showErrors(state.errors);
}

async function poll() {
  try {
    await commands;
    render(await invoke("read_state"));
  } catch (error) {
    showErrors([String(error)]);
  } finally {
    window.setTimeout(poll, document.hidden ? 500 : 50);
  }
}

toggle.addEventListener("click", () => send("toggle"));
microphone.addEventListener("change", () => send("microphone", { id: microphone.value }));
byId("refresh").addEventListener("click", () => send("refresh"));
byId("reconnect").addEventListener("click", () => send("reconnect"));
trayMinimize.addEventListener("change", () => send("trayOnMinimize", { enabled: trayMinimize.checked }));
trayClose.addEventListener("change", () => send("trayOnClose", { enabled: trayClose.checked }));
threshold.addEventListener("input", () => {
  byId("threshold-value").value = `${Number(threshold.value).toFixed(1)} dBFS`;
  send("threshold", { value: Number(threshold.value) });
});
release.addEventListener("input", () => {
  byId("release-value").value = `${release.value} мс`;
  send("release", { value: Number(release.value) });
});
repeat.addEventListener("change", () => send("repeat", { enabled: repeat.checked }));
outputKey.addEventListener("click", () => send("capture", { binding: "output" }));
toggleKey.addEventListener("click", () => send("capture", { binding: "toggle" }));
window.addEventListener("keydown", (event) => {
  if (!snapshot?.capture || event.repeat) return;
  event.preventDefault();
  send("focusedKey", { code: event.code });
}, { capture: true });

poll();
