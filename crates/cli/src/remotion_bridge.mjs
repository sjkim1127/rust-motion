// Node sidecar for `rust-motion remotion ...`.
//
// Rust Motion owns the CLI contract, progress output and exit codes. This
// script does the actual Remotion work by loading the Remotion packages that
// the user's project has installed (`@remotion/bundler` and
// `@remotion/renderer`) and calling their public Node APIs. It talks to the
// Rust process over stdout as newline-delimited JSON events:
//
//   {"type":"stage","message":"..."}
//   {"type":"progress","renderedFrames":..,"encodedFrames":..,"totalFrames":..,"progress":..}
//   {"type":"result","command":"...","...":..}
//   {"type":"error","code":"missing_dependency"|"validation"|"failed","message":"..."}
//
// Remotion is not bundled with Rust Motion. Its licence and the Chromium/FFmpeg
// prerequisites belong to the user's Remotion installation.

import { existsSync, mkdtempSync, rmSync } from 'node:fs';
import { createRequire } from 'node:module';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

class BridgeError extends Error {
  constructor(message, code = 'failed') {
    super(message);
    this.name = 'BridgeError';
    this.code = code;
  }
}

function emit(event) {
  process.stdout.write(`${JSON.stringify(event)}\n`);
}

function findProjectRoot(entryPath) {
  let dir = path.dirname(entryPath);
  for (;;) {
    if (existsSync(path.join(dir, 'package.json'))) {
      return dir;
    }
    const parent = path.dirname(dir);
    if (parent === dir) {
      return path.dirname(entryPath);
    }
    dir = parent;
  }
}

async function loadPackage(specifier, projectRoot) {
  const resolver = createRequire(path.join(projectRoot, 'package.json'));
  let resolved;
  try {
    resolved = resolver.resolve(specifier);
  } catch (error) {
    throw new BridgeError(
      `Could not find ${specifier} from ${projectRoot}. ` +
        `Install the Remotion packages in your project (for example ` +
        `"npm install remotion @remotion/bundler @remotion/renderer react react-dom") ` +
        `and make sure they are compatible with your Node.js version.`,
      'missing_dependency',
    );
  }
  try {
    return await import(pathToFileURL(resolved).href);
  } catch (error) {
    throw new BridgeError(
      `Failed to load ${specifier} (${resolved}): ${error?.message ?? error}`,
      'failed',
    );
  }
}

function requireExport(moduleNamespace, name, specifier) {
  const value = moduleNamespace?.[name] ?? moduleNamespace?.default?.[name];
  if (typeof value !== 'function') {
    throw new BridgeError(
      `${specifier} does not export a ${name}() function; install a Remotion 4.x version.`,
      'missing_dependency',
    );
  }
  return value;
}

function validatePayload(payload) {
  if (!payload || typeof payload !== 'object') {
    throw new BridgeError('Invalid bridge payload.', 'validation');
  }
  if (typeof payload.entry !== 'string' || payload.entry.length === 0) {
    throw new BridgeError('Remotion entry point is required.', 'validation');
  }
  if (!existsSync(payload.entry)) {
    throw new BridgeError(`Remotion entry point does not exist: ${payload.entry}`, 'validation');
  }
  const inputProps = payload.inputProps ?? {};
  if (inputProps === null || typeof inputProps !== 'object' || Array.isArray(inputProps)) {
    throw new BridgeError('inputProps must be a JSON object.', 'validation');
  }
  return inputProps;
}

function summary(composition) {
  if (!composition || typeof composition !== 'object') {
    throw new BridgeError('Remotion returned an invalid composition.', 'failed');
  }
  return {
    id: composition.id,
    width: composition.width,
    height: composition.height,
    fps: composition.fps,
    durationInFrames: composition.durationInFrames,
  };
}

function commonRendererOptions(payload) {
  const options = {};
  if (payload.browserExecutable) {
    options.browserExecutable = payload.browserExecutable;
  }
  if (payload.logLevel) {
    options.logLevel = payload.logLevel;
  }
  return options;
}

function resolveFrameRange(composition, payload) {
  const duration = composition.durationInFrames;
  if (!Number.isInteger(duration) || duration < 1) {
    throw new BridgeError('Remotion returned a composition without a positive durationInFrames.', 'failed');
  }
  const hasRange = payload.frameStart !== undefined && payload.frameStart !== null ||
    (payload.frameEnd !== undefined && payload.frameEnd !== null);
  if (!hasRange) {
    return { frameRange: null, totalFrames: duration };
  }
  const start = payload.frameStart ?? 0;
  const end = payload.frameEnd ?? duration - 1;
  if (!Number.isInteger(start) || start < 0) {
    throw new BridgeError('--frame-start must be a non-negative integer.', 'validation');
  }
  if (!Number.isInteger(end) || end < start) {
    throw new BridgeError('--frame-end must be greater than or equal to --frame-start.', 'validation');
  }
  if (start >= duration || end >= duration) {
    throw new BridgeError(
      `Frame range ${start}..${end} is outside composition "${composition.id}" ` +
        `(0..${duration - 1}).`,
      'validation',
    );
  }
  const frameRange = payload.frameEnd === undefined || payload.frameEnd === null
    ? [start, null]
    : [start, end];
  return { frameRange, totalFrames: end - start + 1 };
}

async function runCommand(payload, inputProps, projectRoot) {
  const bundlerModule = await loadPackage('@remotion/bundler', projectRoot);
  const rendererModule = await loadPackage('@remotion/renderer', projectRoot);
  const bundle = requireExport(bundlerModule, 'bundle', '@remotion/bundler');
  const renderMedia = requireExport(rendererModule, 'renderMedia', '@remotion/renderer');
  const selectComposition = requireExport(rendererModule, 'selectComposition', '@remotion/renderer');
  const common = commonRendererOptions(payload);

  const tempRoot = mkdtempSync(path.join(tmpdir(), 'rust-motion-remotion-'));
  const outDir = path.join(tempRoot, 'bundle');
  try {
    let serveUrl;
    try {
      emit({ type: 'stage', message: `Bundling Remotion project ${payload.entry}` });
      serveUrl = await bundle({
        entryPoint: payload.entry,
        outDir,
        rootDir: projectRoot,
      });
    } catch (error) {
      throw new BridgeError(`Remotion bundling failed: ${error?.message ?? error}`, 'failed');
    }
    if (serveUrl && typeof serveUrl === 'object') {
      serveUrl = serveUrl.serveUrl ?? serveUrl.outputPath ?? serveUrl.path;
    }
    if (typeof serveUrl !== 'string' || serveUrl.length === 0) {
      throw new BridgeError('@remotion/bundler bundle() did not return a bundle path.', 'failed');
    }

    if (payload.command === 'compositions') {
      const getCompositions = requireExport(rendererModule, 'getCompositions', '@remotion/renderer');
      let compositions;
      try {
        compositions = await getCompositions({
          serveUrl,
          inputProps,
          ...common,
        });
      } catch (error) {
        throw new BridgeError(
          `Could not evaluate Remotion compositions: ${error?.message ?? error}`,
          'failed',
        );
      }
      if (!Array.isArray(compositions)) {
        throw new BridgeError('Remotion getCompositions() did not return an array.', 'failed');
      }
      return {
        type: 'result',
        command: 'compositions',
        compositions: compositions.map(summary),
      };
    }

    if (payload.command !== 'render' && payload.command !== 'still') {
      throw new BridgeError(`Unknown bridge command: ${String(payload.command)}`, 'validation');
    }
    if (typeof payload.compositionId !== 'string' || payload.compositionId.length === 0) {
      throw new BridgeError('--composition is required.', 'validation');
    }
    if (typeof payload.output !== 'string' || payload.output.length === 0) {
      throw new BridgeError('--output is required.', 'validation');
    }

    emit({ type: 'stage', message: `Selecting Remotion composition "${payload.compositionId}"` });
    let composition;
    try {
      composition = await selectComposition({
        serveUrl,
        id: payload.compositionId,
        inputProps,
        ...common,
      });
    } catch (error) {
      throw new BridgeError(
        `Could not select Remotion composition "${payload.compositionId}": ${error?.message ?? error}`,
        'failed',
      );
    }
    const compositionSummary = summary(composition);

    if (payload.command === 'still') {
      const frame = payload.frame ?? 0;
      if (!Number.isInteger(frame) || frame < 0) {
        throw new BridgeError('--frame must be a non-negative integer.', 'validation');
      }
      if (frame >= compositionSummary.durationInFrames) {
        throw new BridgeError(
          `Frame ${frame} is outside composition "${compositionSummary.id}" ` +
            `(0..${compositionSummary.durationInFrames - 1}).`,
          'validation',
        );
      }
      const imageFormat = payload.imageFormat ?? 'png';
      try {
        await requireExport(rendererModule, 'renderStill', '@remotion/renderer')({
          composition,
          serveUrl,
          output: payload.output,
          frame,
          inputProps,
          imageFormat,
          ...common,
        });
      } catch (error) {
        throw new BridgeError(`Remotion still render failed: ${error?.message ?? error}`, 'failed');
      }
      return {
        type: 'result',
        command: 'still',
        output: payload.output,
        composition: compositionSummary,
        frame,
        imageFormat,
      };
    }

    const { frameRange, totalFrames } = resolveFrameRange(composition, payload);
    const codec = payload.codec ?? 'h264';
    let lastPercent = -1;
    let emittedFinal = false;
    const onProgress = (progressData) => {
      const renderedRaw = Number.isFinite(progressData?.renderedFrames)
        ? Math.max(0, Math.min(totalFrames, progressData.renderedFrames))
        : 0;
      const progressRaw = Number.isFinite(progressData?.progress)
        ? progressData.progress
        : totalFrames > 0
          ? renderedRaw / totalFrames
          : 0;
      const progress = Math.max(0, Math.min(1, progressRaw));
      const percent = Math.floor(progress * 100);
      if (percent !== lastPercent || (renderedRaw >= totalFrames && !emittedFinal)) {
        lastPercent = percent;
        emittedFinal = renderedRaw >= totalFrames && progress >= 1;
        emit({
          type: 'progress',
          renderedFrames: renderedRaw,
          encodedFrames: Number.isFinite(progressData?.encodedFrames)
            ? progressData.encodedFrames
            : renderedRaw,
          totalFrames,
          progress,
        });
      }
    };

    const renderOptions = {
      composition,
      serveUrl,
      codec,
      outputLocation: payload.output,
      inputProps,
      onProgress,
      ...common,
    };
    if (frameRange !== null) {
      renderOptions.frameRange = frameRange;
    }
    if (payload.crf !== undefined && payload.crf !== null) {
      renderOptions.crf = payload.crf;
    }
    if (payload.concurrency !== undefined && payload.concurrency !== null) {
      renderOptions.concurrency = payload.concurrency;
    }
    try {
      await renderMedia(renderOptions);
    } catch (error) {
      throw new BridgeError(`Remotion render failed: ${error?.message ?? error}`, 'failed');
    }
    if (!emittedFinal || lastPercent < 100) {
      emit({
        type: 'progress',
        renderedFrames: totalFrames,
        encodedFrames: totalFrames,
        totalFrames,
        progress: 1,
      });
    }
    return {
      type: 'result',
      command: 'render',
      output: payload.output,
      composition: compositionSummary,
      codec,
      frames: totalFrames,
    };
  } finally {
    rmSync(tempRoot, { recursive: true, force: true });
  }
}

async function main() {
  const payload = JSON.parse(process.argv[2] ?? '{}');
  const inputProps = validatePayload(payload);
  const entry = path.resolve(payload.entry);
  const projectRoot = findProjectRoot(entry);
  if (payload.browserExecutable && !existsSync(payload.browserExecutable)) {
    throw new BridgeError(
      `Browser executable does not exist: ${payload.browserExecutable}`,
      'validation',
    );
  }
  const result = await runCommand({ ...payload, entry }, inputProps, projectRoot);
  emit(result);
}

try {
  await main();
} catch (error) {
  let code = 'failed';
  if (error instanceof BridgeError) {
    code = error.code;
  } else if (error?.code === 'ERR_MODULE_NOT_FOUND' || error?.code === 'MODULE_NOT_FOUND') {
    code = 'missing_dependency';
  }
  emit({ type: 'error', code, message: String(error instanceof Error ? error.message : error) });
  process.exit(1);
}
