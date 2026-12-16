// Tests for the Node sidecar used by `rust-motion remotion ...`.
//
// Fake @remotion/bundler and @remotion/renderer packages stand in for the real
// Remotion packages, so these tests run without Chromium, FFmpeg or Remotion
// installed. They verify the bridge's message protocol, option mapping,
// validation, cleanup and error codes.

import test from 'node:test';
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const BRIDGE = fileURLToPath(new URL('../src/remotion_bridge.mjs', import.meta.url));

const BUNDLER_MODULE = `
const fs = require('node:fs');
function log(entry) {
  if (process.env.FAKE_REMOTION_LOG) {
    fs.appendFileSync(process.env.FAKE_REMOTION_LOG, JSON.stringify(entry) + '\\n');
  }
}
exports.bundle = async (options) => {
  log({
    fn: 'bundle',
    entryPoint: options.entryPoint,
    outDir: options.outDir,
    rootDir: options.rootDir,
  });
  fs.mkdirSync(options.outDir, { recursive: true });
  fs.writeFileSync(options.outDir + '/index.html', '<!doctype html>');
  return options.outDir;
};
`;

const RENDERER_MODULE = `
const fs = require('node:fs');
function log(entry) {
  if (process.env.FAKE_REMOTION_LOG) {
    fs.appendFileSync(process.env.FAKE_REMOTION_LOG, JSON.stringify(entry) + '\\n');
  }
}
const composition = (id) => ({
  id,
  width: 640,
  height: 360,
  fps: 30,
  durationInFrames: 50,
  defaultProps: { ignored: true },
  props: {},
});
exports.getCompositions = async (options) => {
  log({
    fn: 'getCompositions',
    serveUrl: options.serveUrl,
    inputProps: options.inputProps,
    logLevel: options.logLevel ?? null,
    browserExecutable: options.browserExecutable ?? null,
  });
  if (process.env.FAKE_REMOTION_FAIL === 'compositions') {
    throw new Error('browser failed to evaluate the root');
  }
  return [composition('Demo'), composition('Second')];
};
exports.selectComposition = async (options) => {
  log({
    fn: 'selectComposition',
    serveUrl: options.serveUrl,
    id: options.id,
    inputProps: options.inputProps,
    logLevel: options.logLevel ?? null,
    browserExecutable: options.browserExecutable ?? null,
  });
  if (options.id === 'Missing') {
    throw new Error('No composition with the ID Missing');
  }
  return composition(options.id);
};
exports.renderMedia = async (options) => {
  log({
    fn: 'renderMedia',
    compositionId: options.composition.id,
    serveUrl: options.serveUrl,
    codec: options.codec,
    outputLocation: options.outputLocation,
    inputProps: options.inputProps,
    frameRange: options.frameRange ?? null,
    crf: options.crf ?? null,
    concurrency: options.concurrency ?? null,
    browserExecutable: options.browserExecutable ?? null,
    logLevel: options.logLevel ?? null,
  });
  if (process.env.FAKE_REMOTION_FAIL === 'render') {
    throw new Error('encoder exploded');
  }
  options.onProgress?.({ renderedFrames: 2, encodedFrames: 2, progress: 0.25 });
  options.onProgress?.({ renderedFrames: 4, encodedFrames: 4, progress: 0.5 });
  options.onProgress?.({ renderedFrames: 4, encodedFrames: 4, progress: 0.5 });
  options.onProgress?.({ renderedFrames: 8, encodedFrames: 8, progress: 1 });
  fs.writeFileSync(options.outputLocation, 'fake-video');
  return {};
};
exports.renderStill = async (options) => {
  log({
    fn: 'renderStill',
    compositionId: options.composition.id,
    serveUrl: options.serveUrl,
    output: options.output,
    frame: options.frame,
    imageFormat: options.imageFormat,
    inputProps: options.inputProps,
    browserExecutable: options.browserExecutable ?? null,
    logLevel: options.logLevel ?? null,
  });
  if (process.env.FAKE_REMOTION_FAIL === 'still') {
    throw new Error('still exploded');
  }
  fs.writeFileSync(options.output, 'fake-still');
  return {};
};
`;

function writePackage(root, name, source) {
  const dir = join(root, 'node_modules', ...name.split('/'));
  mkdirSync(dir, { recursive: true });
  writeFileSync(join(dir, 'package.json'), JSON.stringify({ name, version: '0.0.0', main: 'index.cjs' }));
  writeFileSync(join(dir, 'index.cjs'), source);
}

function setupProject({ withRemotion = true } = {}) {
  const root = mkdtempSync(join(tmpdir(), 'rm-remotion-bridge-'));
  writeFileSync(join(root, 'package.json'), JSON.stringify({ name: 'fixture', private: true }));
  mkdirSync(join(root, 'src'), { recursive: true });
  const entry = join(root, 'src', 'index.ts');
  writeFileSync(entry, 'export {};\n');
  if (withRemotion) {
    writePackage(root, '@remotion/bundler', BUNDLER_MODULE);
    writePackage(root, '@remotion/renderer', RENDERER_MODULE);
  }
  const log = join(root, 'calls.jsonl');
  return {
    root,
    entry,
    log,
    calls: () =>
      existsSync(log)
        ? readFileSync(log, 'utf8')
            .trim()
            .split('\n')
            .filter(Boolean)
            .map((line) => JSON.parse(line))
        : [],
    cleanup: () => rmSync(root, { recursive: true, force: true }),
  };
}

function runBridge(payload, project, extraEnv = {}) {
  return new Promise((resolve, reject) => {
    const child = spawn(process.execPath, [BRIDGE, JSON.stringify(payload)], {
      cwd: project.root,
      env: {
        ...process.env,
        FAKE_REMOTION_LOG: project.log,
        ...extraEnv,
      },
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let stdout = '';
    let stderr = '';
    child.stdout.on('data', (chunk) => {
      stdout += chunk.toString();
    });
    child.stderr.on('data', (chunk) => {
      stderr += chunk.toString();
    });
    child.on('error', reject);
    child.on('close', (code) => {
      let events;
      try {
        events = stdout
          .trim()
          .split('\n')
          .filter(Boolean)
          .map((line) => JSON.parse(line));
      } catch (error) {
        reject(new Error(`bridge emitted non-JSON stdout: ${stdout}\n${error.message}`));
        return;
      }
      resolve({ code, events, stderr });
    });
  });
}

function resultEvent(events) {
  const result = events.find((event) => event.type === 'result');
  assert.ok(result, `expected a result event, got ${JSON.stringify(events)}`);
  return result;
}

function errorEvent(events) {
  const error = events.find((event) => event.type === 'error');
  assert.ok(error, `expected an error event, got ${JSON.stringify(events)}`);
  return error;
}

test('compositions: bundles, calls getCompositions and cleans the bundle', async () => {
  const project = setupProject();
  try {
    const { code, events } = await runBridge(
      {
        command: 'compositions',
        entry: project.entry,
        inputProps: { lang: 'en' },
        logLevel: 'info',
      },
      project,
    );
    assert.equal(code, 0);
    const result = resultEvent(events);
    assert.equal(result.command, 'compositions');
    assert.deepEqual(result.compositions, [
      { id: 'Demo', width: 640, height: 360, fps: 30, durationInFrames: 50 },
      { id: 'Second', width: 640, height: 360, fps: 30, durationInFrames: 50 },
    ]);
    assert.ok(events.some((event) => event.type === 'stage' && /Bundling/.test(event.message)));

    const calls = project.calls();
    const bundle = calls.find((call) => call.fn === 'bundle');
    assert.equal(bundle.entryPoint, project.entry);
    assert.equal(bundle.rootDir, project.root);
    assert.ok(bundle.outDir.startsWith(tmpdir()));
    assert.equal(existsSync(bundle.outDir), false, 'temporary bundle directory should be removed');

    const list = calls.find((call) => call.fn === 'getCompositions');
    assert.equal(list.serveUrl, bundle.outDir);
    assert.deepEqual(list.inputProps, { lang: 'en' });
    assert.equal(list.logLevel, 'info');
    assert.equal(list.browserExecutable, null);
  } finally {
    project.cleanup();
  }
});

test('render: maps options to renderMedia, forwards progress and reports frames', async () => {
  const project = setupProject();
  try {
    const output = join(project.root, 'out', 'clip.mp4');
    mkdirSync(dirname(output), { recursive: true });
    const { code, events } = await runBridge(
      {
        command: 'render',
        entry: project.entry,
        compositionId: 'Demo',
        output,
        inputProps: { title: 'Hello' },
        codec: 'h265',
        crf: 20,
        concurrency: 2,
        frameStart: 10,
        frameEnd: 20,
        browserExecutable: process.execPath,
        logLevel: 'verbose',
      },
      project,
    );
    assert.equal(code, 0);
    const result = resultEvent(events);
    assert.equal(result.command, 'render');
    assert.equal(result.output, output);
    assert.equal(result.codec, 'h265');
    assert.equal(result.frames, 11);
    assert.deepEqual(result.composition, {
      id: 'Demo',
      width: 640,
      height: 360,
      fps: 30,
      durationInFrames: 50,
    });

    const calls = project.calls();
    const select = calls.find((call) => call.fn === 'selectComposition');
    assert.equal(select.id, 'Demo');
    assert.deepEqual(select.inputProps, { title: 'Hello' });

    const render = calls.find((call) => call.fn === 'renderMedia');
    assert.equal(render.compositionId, 'Demo');
    assert.equal(render.codec, 'h265');
    assert.equal(render.outputLocation, output);
    assert.deepEqual(render.inputProps, { title: 'Hello' });
    assert.deepEqual(render.frameRange, [10, 20]);
    assert.equal(render.crf, 20);
    assert.equal(render.concurrency, 2);
    assert.equal(render.browserExecutable, process.execPath);
    assert.equal(render.logLevel, 'verbose');

    const progress = events.filter((event) => event.type === 'progress');
    assert.ok(progress.length >= 2);
    assert.ok(progress.every((event) => event.totalFrames === 11));
    assert.deepEqual(progress.at(-1), {
      type: 'progress',
      renderedFrames: 11,
      encodedFrames: 11,
      totalFrames: 11,
      progress: 1,
    });
    assert.ok(progress.some((event) => event.progress > 0 && event.progress < 1));
    assert.equal(existsSync(output), true);
  } finally {
    project.cleanup();
  }
});

test('render: omits frameRange when no range is given and uses defaults', async () => {
  const project = setupProject();
  try {
    const output = join(project.root, 'full.mp4');
    const { code, events } = await runBridge(
      {
        command: 'render',
        entry: project.entry,
        compositionId: 'Demo',
        output,
      },
      project,
    );
    assert.equal(code, 0);
    const result = resultEvent(events);
    assert.equal(result.codec, 'h264');
    assert.equal(result.frames, 50);
    const render = project.calls().find((call) => call.fn === 'renderMedia');
    assert.equal(render.frameRange, null);
    assert.equal(render.codec, 'h264');
    assert.equal(render.crf, null);
    assert.equal(render.concurrency, null);
    assert.deepEqual(render.inputProps, {});
  } finally {
    project.cleanup();
  }
});

test('render: open-ended frame range uses [start, null] and reports remaining frames', async () => {
  const project = setupProject();
  try {
    const output = join(project.root, 'tail.mp4');
    const { code, events } = await runBridge(
      {
        command: 'render',
        entry: project.entry,
        compositionId: 'Demo',
        output,
        frameStart: 40,
      },
      project,
    );
    assert.equal(code, 0);
    const result = resultEvent(events);
    assert.equal(result.frames, 10);
    const render = project.calls().find((call) => call.fn === 'renderMedia');
    assert.deepEqual(render.frameRange, [40, null]);
  } finally {
    project.cleanup();
  }
});

test('still: maps frame, output and image format to renderStill', async () => {
  const project = setupProject();
  try {
    const output = join(project.root, 'thumb.jpeg');
    const { code, events } = await runBridge(
      {
        command: 'still',
        entry: project.entry,
        compositionId: 'Demo',
        output,
        frame: 7,
        imageFormat: 'jpeg',
        inputProps: { n: 1 },
        logLevel: 'warn',
      },
      project,
    );
    assert.equal(code, 0);
    const result = resultEvent(events);
    assert.equal(result.command, 'still');
    assert.equal(result.output, output);
    assert.equal(result.frame, 7);
    assert.equal(result.imageFormat, 'jpeg');
    assert.deepEqual(result.composition, {
      id: 'Demo',
      width: 640,
      height: 360,
      fps: 30,
      durationInFrames: 50,
    });
    const still = project.calls().find((call) => call.fn === 'renderStill');
    assert.equal(still.compositionId, 'Demo');
    assert.equal(still.output, output);
    assert.equal(still.frame, 7);
    assert.equal(still.imageFormat, 'jpeg');
    assert.deepEqual(still.inputProps, { n: 1 });
    assert.equal(still.logLevel, 'warn');
    assert.equal(existsSync(output), true);
  } finally {
    project.cleanup();
  }
});

test('missing Remotion packages report missing_dependency and install guidance', async () => {
  const project = setupProject({ withRemotion: false });
  try {
    const { code, events } = await runBridge(
      { command: 'compositions', entry: project.entry },
      project,
    );
    assert.equal(code, 1);
    const error = errorEvent(events);
    assert.equal(error.code, 'missing_dependency');
    assert.match(error.message, /@remotion\/bundler/);
    assert.match(error.message, /npm install remotion @remotion\/bundler @remotion\/renderer/);
    assert.equal(events.some((event) => event.type === 'result'), false);
  } finally {
    project.cleanup();
  }
});

test('validation: missing entry, non-object props and bad frame ranges fail before rendering', async () => {
  const project = setupProject();
  try {
    const missingEntry = await runBridge(
      { command: 'compositions', entry: join(project.root, 'nope.ts') },
      project,
    );
    assert.equal(missingEntry.code, 1);
    assert.equal(errorEvent(missingEntry.events).code, 'validation');
    assert.match(errorEvent(missingEntry.events).message, /does not exist/);

    const badProps = await runBridge(
      {
        command: 'compositions',
        entry: project.entry,
        inputProps: ['not', 'an', 'object'],
      },
      project,
    );
    assert.equal(errorEvent(badProps.events).code, 'validation');
    assert.match(errorEvent(badProps.events).message, /inputProps must be a JSON object/);

    const badRange = await runBridge(
      {
        command: 'render',
        entry: project.entry,
        compositionId: 'Demo',
        output: join(project.root, 'out.mp4'),
        frameStart: 10,
        frameEnd: 60,
      },
      project,
    );
    assert.equal(errorEvent(badRange.events).code, 'validation');
    assert.match(errorEvent(badRange.events).message, /outside composition "Demo"/);
    assert.equal(project.calls().some((call) => call.fn === 'renderMedia'), false);

    const badStillFrame = await runBridge(
      {
        command: 'still',
        entry: project.entry,
        compositionId: 'Demo',
        output: join(project.root, 'out.png'),
        frame: 50,
      },
      project,
    );
    assert.equal(errorEvent(badStillFrame.events).code, 'validation');
    assert.match(errorEvent(badStillFrame.events).message, /outside composition "Demo"/);
  } finally {
    project.cleanup();
  }
});

test('renderer failures become failed errors and temporary bundles are cleaned up', async () => {
  const project = setupProject();
  try {
    const output = join(project.root, 'fail.mp4');
    const { code, events } = await runBridge(
      {
        command: 'render',
        entry: project.entry,
        compositionId: 'Demo',
        output,
      },
      project,
      { FAKE_REMOTION_FAIL: 'render' },
    );
    assert.equal(code, 1);
    const error = errorEvent(events);
    assert.equal(error.code, 'failed');
    assert.match(error.message, /Remotion render failed: encoder exploded/);

    const bundle = project.calls().find((call) => call.fn === 'bundle');
    assert.equal(existsSync(bundle.outDir), false);

    const missingComposition = await runBridge(
      {
        command: 'render',
        entry: project.entry,
        compositionId: 'Missing',
        output: join(project.root, 'missing.mp4'),
      },
      project,
    );
    assert.equal(errorEvent(missingComposition.events).code, 'failed');
    assert.match(
      errorEvent(missingComposition.events).message,
      /Could not select Remotion composition "Missing"/,
    );
  } finally {
    project.cleanup();
  }
});
