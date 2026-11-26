import { after, before, test } from "node:test";
import assert from "node:assert/strict";
import { createServer } from "node:http";
import { readFile } from "node:fs/promises";
import { extname, join, normalize } from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const root = fileURLToPath(new URL("..", import.meta.url));
const types = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };

let server;
let browser;
let page;

before(async () => {
  server = createServer(async (request, response) => {
    const path = normalize(join(root, new URL(request.url, "http://x").pathname));
    try {
      const body = await readFile(path);
      response.writeHead(200, { "content-type": types[extname(path)] ?? "application/octet-stream" });
      response.end(body);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  browser = await chromium.launch();
  page = await browser.newPage();
  page.on("pageerror", (error) => console.error(error));
  await page.goto(`http://127.0.0.1:${server.address().port}/test/page.html`);
});

after(async () => {
  await browser?.close();
  server?.close();
});

// Claude: each case renders offline in the page and returns plain numbers, since
// an OfflineAudioContext renders the same samples every time.
function render(body) {
  return page.evaluate(`(async () => {
    const { Mixer } = await import("/mixer.js");
    const rate = 48000;
    const context = new OfflineAudioContext(2, rate, rate);
    const mixer = await Mixer.create(context, { inputs: 2, outputs: 2 });
    const tone = (hz, amplitude) => {
      const oscillator = new OscillatorNode(context, { frequency: hz });
      const gain = new GainNode(context, { gain: amplitude });
      oscillator.connect(gain);
      oscillator.start();
      return gain;
    };
    const peak = (buffer, from, to) => {
      let peak = 0;
      for (let channel = 0; channel < buffer.numberOfChannels; channel++) {
        const samples = buffer.getChannelData(channel);
        for (let frame = Math.round(from * rate); frame < Math.round(to * rate); frame++) {
          peak = Math.max(peak, Math.abs(samples[frame]));
        }
      }
      return peak;
    };
    const at = (seconds, change) =>
      context.suspend(seconds).then(async () => {
        await change();
        await context.resume();
      });
    ${body}
  })()`);
}

const STRIP = 0.5 * Math.SQRT1_2;

test("a tone reaches program at its strip's level until its fader closes", async () => {
  const [playing, closed] = await render(`
    tone(440, 0.5).connect(mixer.node, 0, await mixer.addChannel("tone"));
    mixer.node.connect(context.destination, mixer.output("program"));
    at(0.6, () => mixer.fader("tone", -Infinity));
    const buffer = await context.startRendering();
    return [peak(buffer, 0.3, 0.55), peak(buffer, 0.7, 1.0)];
  `);
  assert.ok(Math.abs(playing - STRIP) < 0.01, `program peaked at ${playing}`);
  assert.equal(closed, 0);
});

test("an aux plays a pre-fader send on its own output", async () => {
  const [aux, program] = await render(`
    tone(440, 0.5).connect(mixer.node, 0, await mixer.addChannel("tone"));
    const monitor = await mixer.addAux("monitor");
    await mixer.send("tone", "monitor", 0, "pre");
    await mixer.fader("tone", -Infinity);
    const merger = new ChannelMergerNode(context, { numberOfInputs: 2 });
    mixer.node.connect(merger, monitor, 0);
    mixer.node.connect(merger, mixer.output("program"), 1);
    merger.connect(context.destination);
    const buffer = await context.startRendering();
    const left = { numberOfChannels: 1, getChannelData: () => buffer.getChannelData(0) };
    const right = { numberOfChannels: 1, getChannelData: () => buffer.getChannelData(1) };
    return [peak(left, 0.3, 1.0), peak(right, 0.3, 1.0)];
  `);
  assert.ok(Math.abs(aux - STRIP) < 0.01, `monitor peaked at ${aux}`);
  assert.equal(program, 0);
});

test("snapshots arrive while it plays and refusals reject", async () => {
  const result = await render(`
    let snapshots = 0;
    mixer.addEventListener("snapshot", () => snapshots++);
    tone(440, 0.5).connect(mixer.node, 0, await mixer.addChannel("tone", "stereo"));
    await mixer.mute("tone", true);
    await context.startRendering();
    await new Promise((resolve) => setTimeout(resolve, 100));
    const snapshot = await mixer.read();
    const refusal = await mixer.fader("ghost", 0).then(() => null, (error) => error.message);
    return {
      snapshots,
      channel: snapshot.channels[0],
      program: snapshot.outputs[0].peakDbfs,
      refusal,
    };
  `);
  assert.ok(result.snapshots > 10, `${result.snapshots} snapshots`);
  assert.equal(result.channel.name, "tone");
  assert.equal(result.channel.settings.muted, true);
  assert.ok(Math.abs(result.channel.peakDbfs[0] - 20 * Math.log10(0.5)) < 0.5);
  assert.deepEqual(result.program, [-Infinity, -Infinity]);
  assert.equal(result.refusal, "no output named ghost");
});

test("a saved scene comes back, closed faders included, and names what is missing", async () => {
  const result = await render(`
    await mixer.addChannel("tone");
    await mixer.addAux("monitor");
    await mixer.fader("tone", -Infinity);
    await mixer.send("tone", "monitor", -6, "pre");
    const saved = JSON.stringify(await mixer.scene());
    await mixer.fader("tone", 0);
    await mixer.send("tone", "monitor", 0, "post");
    await mixer.remove("monitor");
    const skipped = await mixer.recall(JSON.parse(saved));
    const scene = await mixer.scene();
    return { skipped, settings: scene.channels[0].settings };
  `);
  assert.deepEqual(result.skipped, ["no output named monitor"]);
  assert.equal(result.settings.faderDb, -Infinity);
});
