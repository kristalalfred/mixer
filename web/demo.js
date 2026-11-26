import { Mixer } from "./mixer.js";

const TAPER = [
  [0.02, -80],
  [0.08, -60],
  [0.2, -40],
  [0.38, -20],
  [0.52, -10],
  [0.75, 0],
  [1, 10],
];
const WARN_DB = -18;
const HOT_DB = -6;
const TONES = [220, 330, 440, 550, 660];

function dbAt(position) {
  if (position < TAPER[0][0]) {
    return -Infinity;
  }
  for (let index = 1; index < TAPER.length; index++) {
    const [lowPosition, lowDb] = TAPER[index - 1];
    const [highPosition, highDb] = TAPER[index];
    if (position <= highPosition) {
      return lowDb + ((position - lowPosition) / (highPosition - lowPosition)) * (highDb - lowDb);
    }
  }
  return TAPER.at(-1)[1];
}

function positionOf(db) {
  if (!(db >= TAPER[0][1])) {
    return 0;
  }
  for (let index = 1; index < TAPER.length; index++) {
    const [lowPosition, lowDb] = TAPER[index - 1];
    const [highPosition, highDb] = TAPER[index];
    if (db <= highDb) {
      return lowPosition + ((db - lowDb) / (highDb - lowDb)) * (highPosition - lowPosition);
    }
  }
  return 1;
}

function label(db) {
  return db === -Infinity ? "-∞" : `${db > 0 ? "+" : ""}${db.toFixed(1)}`;
}

const context = new AudioContext({ latencyHint: "interactive" });
const sources = new Map();
const strips = new Map();
let mixer;

const notice = document.querySelector(".notice");
let noticeTimer;

function tell(error) {
  notice.textContent = error.message ?? String(error);
  notice.hidden = false;
  clearTimeout(noticeTimer);
  noticeTimer = setTimeout(() => (notice.hidden = true), 5000);
}

function unique(base) {
  let name = base;
  for (let count = 2; strips.has(name); count++) {
    name = `${base} ${count}`;
  }
  return name;
}

function strip(name, { removable }) {
  const element = document.querySelector("#strip").content.firstElementChild.cloneNode(true);
  element.querySelector(".name").textContent = name;
  const fader = element.querySelector(".fader");
  const db = element.querySelector(".db");
  const pan = element.querySelector(".pan");
  const mute = element.querySelector(".mute");
  const remove = element.querySelector(".remove");

  const setFader = (level) => {
    fader.value = Math.round(positionOf(level) * 1000);
    db.textContent = label(level);
  };
  setFader(0);
  fader.addEventListener("input", () => {
    const level = dbAt(fader.value / 1000);
    db.textContent = label(level);
    mixer.fader(name, level).catch(tell);
  });
  fader.addEventListener("dblclick", () => {
    setFader(0);
    mixer.fader(name, 0).catch(tell);
  });
  mute.addEventListener("click", () => {
    const muted = mute.getAttribute("aria-pressed") !== "true";
    mute.setAttribute("aria-pressed", String(muted));
    mixer.mute(name, muted).catch(tell);
  });
  if (removable) {
    pan.addEventListener("input", () => mixer.pan(name, pan.value / 100).catch(tell));
    pan.addEventListener("dblclick", () => {
      pan.value = 0;
      mixer.pan(name, 0).catch(tell);
    });
    remove.addEventListener("click", () => removeChannel(name));
  } else {
    pan.remove();
    remove.remove();
    element.classList.add("main");
  }
  const show = (settings) => {
    setFader(settings.faderDb);
    mute.setAttribute("aria-pressed", String(settings.muted));
    if (removable) {
      pan.value = Math.round(settings.pan * 100);
    }
  };
  const entry = { element, meter: element.querySelector(".meter"), show };
  strips.set(name, entry);
  return entry;
}

function drawMeter(canvas, peaks) {
  const draw = canvas.getContext("2d");
  const { width, height } = canvas;
  draw.clearRect(0, 0, width, height);
  const bar = (width - 2) / 2;
  peaks.forEach((peak, side) => {
    const top = height - positionOf(peak) * height;
    const x = side * (bar + 2);
    const zones = [
      [-Infinity, WARN_DB, "--good"],
      [WARN_DB, HOT_DB, "--warn"],
      [HOT_DB, Infinity, "--hot"],
    ];
    for (const [from, to, color] of zones) {
      const zoneBottom = height - positionOf(Math.max(from, -80)) * height;
      const zoneTop = height - positionOf(Math.min(to, 10)) * height;
      const lit = Math.max(top, zoneTop);
      if (lit < zoneBottom) {
        draw.fillStyle = getComputedStyle(document.documentElement).getPropertyValue(color);
        draw.fillRect(x, lit, bar, zoneBottom - lit);
      }
    }
  });
}

async function addChannel(base, layout, node, stop) {
  const name = unique(base);
  const input = await mixer.addChannel(name, layout);
  node.connect(mixer.node, 0, input);
  sources.set(name, { node, stop });
  document.querySelector(".strips").append(strip(name, { removable: true }).element);
}

async function removeChannel(name) {
  try {
    await mixer.remove(name);
  } catch (error) {
    tell(error);
    return;
  }
  const source = sources.get(name);
  source.node.disconnect();
  source.stop();
  sources.delete(name);
  strips.get(name).element.remove();
  strips.delete(name);
}

const add = {
  tone: async () => {
    const hz = TONES[sources.size % TONES.length];
    const oscillator = new OscillatorNode(context, { frequency: hz });
    const gain = new GainNode(context, { gain: 0.25 });
    oscillator.connect(gain);
    oscillator.start();
    await addChannel(`${hz} Hz`, "mono", gain, () => oscillator.stop());
  },
  mic: async () => {
    const stream = await navigator.mediaDevices.getUserMedia({
      audio: { echoCancellation: false, noiseSuppression: false, autoGainControl: false },
    });
    const node = new MediaStreamAudioSourceNode(context, { mediaStream: stream });
    await addChannel("Mic", "mono", node, () => stream.getTracks().forEach((track) => track.stop()));
  },
  file: () => document.querySelector("input[type=file]").click(),
};

document.querySelector("input[type=file]").addEventListener("change", async (event) => {
  const file = event.target.files[0];
  event.target.value = "";
  if (!file) {
    return;
  }
  try {
    const buffer = await context.decodeAudioData(await file.arrayBuffer());
    const node = new AudioBufferSourceNode(context, { buffer, loop: true });
    node.start();
    const layout = buffer.numberOfChannels > 1 ? "stereo" : "mono";
    await addChannel(file.name.replace(/\.[^.]+$/, ""), layout, node, () => node.stop());
  } catch (error) {
    tell(error);
  }
});

for (const button of document.querySelectorAll("[data-source]")) {
  button.addEventListener("click", () => add[button.dataset.source]().catch(tell));
}

function showProgram() {
  const program = strip("program", { removable: false });
  const loudness = document.createElement("div");
  loudness.className = "loudness";
  loudness.innerHTML = "<span>M</span><b></b><span>S</span><b></b><span>I</span><b></b>";
  program.element.append(loudness);
  program.loudness = loudness.querySelectorAll("b");
  document.querySelector(".program").append(program.element);
}

let frame = null;

function render() {
  frame = null;
  const snapshot = mixer.snapshot;
  for (const channel of snapshot.channels) {
    const entry = strips.get(channel.name);
    if (entry) {
      drawMeter(entry.meter, channel.peakDbfs);
    }
  }
  const output = snapshot.outputs.find((output) => output.kind === "program");
  const program = strips.get("program");
  drawMeter(program.meter, output.peakDbfs);
  const { momentaryLufs, shortTermLufs, integratedLufs } = snapshot.loudness;
  [momentaryLufs, shortTermLufs, integratedLufs].forEach((value, index) => {
    program.loudness[index].textContent = label(value);
  });
}

const SCENE = "mixer-scene";
const save = document.querySelector(".scenes .save");
const recall = document.querySelector(".scenes .recall");

function stored() {
  try {
    return localStorage.getItem(SCENE);
  } catch {
    return null;
  }
}

save.addEventListener("click", async () => {
  try {
    const scene = JSON.stringify(await mixer.scene());
    try {
      localStorage.setItem(SCENE, scene);
    } catch {}
    recall.dataset.scene = scene;
    recall.disabled = false;
  } catch (error) {
    tell(error);
  }
});

recall.addEventListener("click", async () => {
  try {
    const skipped = await mixer.recall(JSON.parse(recall.dataset.scene));
    const scene = await mixer.scene();
    for (const item of [...scene.channels, ...scene.outputs]) {
      strips.get(item.name)?.show(item.settings);
    }
    if (skipped.length > 0) {
      tell(new Error(skipped.join("; ")));
    }
  } catch (error) {
    tell(error);
  }
});

document.querySelector(".start button").addEventListener("click", async () => {
  try {
    await context.resume();
    mixer = await Mixer.create(context, { inputs: 16, outputs: 4 });
  } catch (error) {
    tell(error);
    return;
  }
  mixer.node.connect(context.destination, mixer.output("program"));
  mixer.addEventListener("snapshot", () => {
    frame ??= requestAnimationFrame(render);
  });
  mixer.addEventListener("notice", (event) => tell(new Error(event.detail)));
  showProgram();
  save.disabled = false;
  const previous = stored();
  if (previous) {
    recall.dataset.scene = previous;
    recall.disabled = false;
  }
  document.querySelector(".start").hidden = true;
});
