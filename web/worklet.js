const QUANTUM = 128;
const SNAPSHOTS_PER_SECOND = 30;

function encode(text) {
  const bytes = [];
  for (const char of text) {
    let code = char.codePointAt(0);
    if (code < 0x80) {
      bytes.push(code);
    } else if (code < 0x800) {
      bytes.push(0xc0 | (code >> 6), 0x80 | (code & 0x3f));
    } else if (code < 0x10000) {
      bytes.push(0xe0 | (code >> 12), 0x80 | ((code >> 6) & 0x3f), 0x80 | (code & 0x3f));
    } else {
      bytes.push(
        0xf0 | (code >> 18),
        0x80 | ((code >> 12) & 0x3f),
        0x80 | ((code >> 6) & 0x3f),
        0x80 | (code & 0x3f),
      );
    }
  }
  return Uint8Array.from(bytes);
}

function decode(bytes) {
  let text = "";
  for (let index = 0; index < bytes.length; ) {
    const first = bytes[index];
    let code;
    let length;
    if (first < 0x80) {
      [code, length] = [first, 1];
    } else if (first < 0xe0) {
      [code, length] = [first & 0x1f, 2];
    } else if (first < 0xf0) {
      [code, length] = [first & 0x0f, 3];
    } else {
      [code, length] = [first & 0x07, 4];
    }
    for (let next = 1; next < length; next++) {
      code = (code << 6) | (bytes[index + next] & 0x3f);
    }
    text += String.fromCodePoint(code);
    index += length;
  }
  return text;
}

class MixerProcessor extends AudioWorkletProcessor {
  constructor(options) {
    super();
    const { wasm, inputs, outputs } = options.processorOptions;
    try {
      this.wasm = new WebAssembly.Instance(new WebAssembly.Module(wasm), {}).exports;
    } catch (error) {
      this.port.postMessage({ failed: String(error) });
      return;
    }
    this.handle = this.wasm.mixer_new(sampleRate, inputs, outputs);
    if (this.handle === 0) {
      this.port.postMessage({ failed: "the mixer could not start" });
      return;
    }
    this.inputCount = inputs;
    this.outputCount = outputs;
    this.views = null;
    this.blocks = 0;
    this.snapshotEvery = Math.max(1, Math.round(sampleRate / QUANTUM / SNAPSHOTS_PER_SECOND));
    this.port.onmessage = (event) => this.answer(event.data);
    this.port.postMessage({ ready: true });
  }

  call(text) {
    const bytes = encode(text);
    const pointer = this.wasm.mixer_message(this.handle, bytes.length);
    new Uint8Array(this.wasm.memory.buffer, pointer, bytes.length).set(bytes);
    return this.read(this.wasm.mixer_request(this.handle));
  }

  read(length) {
    const pointer = this.wasm.mixer_message_ptr(this.handle);
    return decode(new Uint8Array(this.wasm.memory.buffer, pointer, length));
  }

  answer({ id, request }) {
    if (request === "close") {
      this.wasm.mixer_free(this.handle);
      this.handle = 0;
      this.port.postMessage({ id, answer: '{"ok":"done"}' });
      return;
    }
    this.port.postMessage({ id, answer: this.call(request) });
  }

  buffers() {
    const memory = this.wasm.memory.buffer;
    if (this.views?.memory !== memory) {
      const view = (pointer) => new Float32Array(memory, pointer, 2 * QUANTUM);
      this.views = {
        memory,
        inputs: Array.from({ length: this.inputCount }, (_, index) =>
          view(this.wasm.mixer_input(this.handle, index)),
        ),
        outputs: Array.from({ length: this.outputCount }, (_, index) =>
          view(this.wasm.mixer_output(this.handle, index)),
        ),
      };
    }
    return this.views;
  }

  process(inputs, outputs) {
    if (!this.handle) {
      return false;
    }
    const views = this.buffers();
    inputs.forEach((channels, index) => {
      const view = views.inputs[index];
      if (channels.length === 0) {
        view.fill(0);
        return;
      }
      view.set(channels[0], 0);
      view.set(channels[1] ?? channels[0], QUANTUM);
    });
    this.wasm.mixer_process(this.handle);
    const after = this.buffers();
    outputs.forEach((channels, index) => {
      const view = after.outputs[index];
      channels[0]?.set(view.subarray(0, QUANTUM));
      channels[1]?.set(view.subarray(QUANTUM));
    });

    this.blocks += 1;
    if (this.blocks % this.snapshotEvery === 0) {
      const notices = this.read(this.wasm.mixer_maintain(this.handle));
      this.port.postMessage({ snapshot: this.call('{"op":"snapshot"}'), notices });
    }
    return true;
  }
}

registerProcessor("mixer", MixerProcessor);
