const SILENT = /(Db|Dbfs|Lufs|Dbtp)$|^db$/;

// Claude: JSON has no infinities, so the worklet sends -inf levels as null.
function revive(key, value) {
  if (!SILENT.test(key)) {
    return value;
  }
  if (Array.isArray(value)) {
    return value.map((level) => level ?? -Infinity);
  }
  return value ?? -Infinity;
}

function parse(text) {
  return JSON.parse(text, revive);
}

export class MixerError extends Error {}

export class Mixer extends EventTarget {
  static async create(context, options = {}) {
    const inputs = options.inputs ?? 8;
    const outputs = options.outputs ?? 4;
    const wasm = options.wasm ?? new URL("./mixer.wasm", import.meta.url);
    await context.audioWorklet.addModule(new URL("./worklet.js", import.meta.url));
    const response = await fetch(wasm);
    if (!response.ok) {
      throw new MixerError(`cannot load ${wasm}: ${response.status}`);
    }
    const node = new AudioWorkletNode(context, "mixer", {
      numberOfInputs: inputs,
      numberOfOutputs: outputs,
      outputChannelCount: Array(outputs).fill(2),
      channelCount: 2,
      channelCountMode: "explicit",
      channelInterpretation: "speakers",
      processorOptions: { wasm: await response.arrayBuffer(), inputs, outputs },
    });
    const mixer = new Mixer(node);
    await mixer.#ready;
    return mixer;
  }

  #pending = new Map();
  #next = 0;
  #ready;
  #inputs = new Map();
  #outputs = new Map([["program", 0]]);

  constructor(node) {
    super();
    this.node = node;
    this.snapshot = null;
    this.#ready = new Promise((resolve, reject) => {
      node.port.onmessage = ({ data }) => {
        if (data.ready) {
          node.port.onmessage = ({ data }) => this.#receive(data);
          resolve();
        } else if (data.failed) {
          reject(new MixerError(data.failed));
        }
      };
    });
  }

  input(channel) {
    return this.#inputs.get(channel);
  }

  output(name) {
    return this.#outputs.get(name);
  }

  async addChannel(name, layout = "mono") {
    const { input } = await this.#ask({ op: "addChannel", name, layout });
    this.#inputs.set(name, input);
    return input;
  }

  async addAux(name) {
    const { output } = await this.#ask({ op: "addAux", name });
    this.#outputs.set(name, output);
    return output;
  }

  async addMixMinus(channel, name) {
    const { output } = await this.#ask({ op: "addMixMinus", channel, name });
    this.#outputs.set(name, output);
    return output;
  }

  async remove(name) {
    const { removed } = await this.#ask({ op: "remove", name });
    this.#inputs.delete(name);
    for (const output of removed) {
      this.#outputs.delete(output);
    }
    return removed;
  }

  trim(channel, db) {
    return this.#ask({ op: "trim", channel, db });
  }

  fader(target, db) {
    return this.#ask({ op: "fader", target, db });
  }

  mute(target, muted) {
    return this.#ask({ op: "mute", target, muted });
  }

  pan(channel, pan) {
    return this.#ask({ op: "pan", channel, pan });
  }

  program(channel, assigned) {
    return this.#ask({ op: "program", channel, assigned });
  }

  send(channel, aux, db, tap = "post") {
    return this.#ask({ op: "send", channel, aux, db, tap });
  }

  param(insert, param, value) {
    return this.#ask({ op: "param", insert, param, value: String(value) });
  }

  async scene() {
    const { scene } = await this.#ask({ op: "scene" });
    return scene;
  }

  async recall(scene) {
    const { skipped } = await this.#ask({ op: "recall", scene });
    return skipped;
  }

  async read() {
    const { snapshot } = await this.#ask({ op: "snapshot" });
    return snapshot;
  }

  async close() {
    await this.#send("close");
    this.node.disconnect();
  }

  #ask(request) {
    return this.#send(JSON.stringify(request));
  }

  #send(request) {
    const id = this.#next++;
    return new Promise((resolve, reject) => {
      this.#pending.set(id, { resolve, reject });
      this.node.port.postMessage({ id, request });
    });
  }

  #receive(data) {
    if (data.snapshot) {
      this.snapshot = parse(data.snapshot).ok.snapshot;
      this.dispatchEvent(new CustomEvent("snapshot", { detail: this.snapshot }));
      for (const notice of JSON.parse(data.notices)) {
        this.dispatchEvent(new CustomEvent("notice", { detail: notice }));
      }
      return;
    }
    const waiting = this.#pending.get(data.id);
    this.#pending.delete(data.id);
    const answer = parse(data.answer);
    if ("error" in answer) {
      waiting.reject(new MixerError(answer.error));
    } else {
      waiting.resolve(answer.ok);
    }
  }
}
