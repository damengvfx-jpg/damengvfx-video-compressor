// Downloads ffmpeg, ffprobe and DeepFilterNet into src-tauri/binaries/ with
// Tauri's sidecar naming (<name>-<target-triple>[.exe]).
// Usage: node scripts/fetch-binaries.mjs [target-triple]
import { execSync } from "node:child_process";
import { chmodSync, copyFileSync, existsSync, mkdirSync, mkdtempSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const DEEP_FILTER_VERSION = "0.5.6";
const target = process.argv[2] || execSync("rustc -vV").toString().match(/host: (\S+)/)[1];
const outDir = join(import.meta.dirname, "..", "src-tauri", "binaries");
mkdirSync(outDir, { recursive: true });
const isWin = target.includes("windows");
const ext = isWin ? ".exe" : "";

async function download(url, dest) {
  console.log(`下载 ${url}`);
  const res = await fetch(url, { redirect: "follow" });
  if (!res.ok) throw new Error(`${url}: HTTP ${res.status}`);
  writeFileSync(dest, Buffer.from(await res.arrayBuffer()));
}

function unzip(zip, dir) {
  mkdirSync(dir, { recursive: true });
  execSync(isWin ? `tar -xf "${zip}" -C "${dir}"` : `unzip -o -q "${zip}" -d "${dir}"`);
}

function findFile(dir, name) {
  for (const e of readdirSync(dir)) {
    const p = join(dir, e);
    if (statSync(p).isDirectory()) {
      const f = findFile(p, name);
      if (f) return f;
    } else if (e === name) return p;
  }
  return null;
}

function install(src, name) {
  const dest = join(outDir, `${name}-${target}${ext}`);
  copyFileSync(src, dest);
  if (!isWin) chmodSync(dest, 0o755);
  console.log(`  -> ${dest}`);
}

// Martin Riedl's static macOS/Linux builds (include libx264); latest numbered release
async function martinRiedl(os, arch) {
  const html = await (await fetch("https://ffmpeg.martin-riedl.de/")).text();
  const re = new RegExp(`/download/${os}/${arch}/(\\d+)_(\\d+(?:\\.\\d+)*)/ffmpeg\\.zip`, "g");
  const builds = [...html.matchAll(re)].sort((a, b) => Number(b[1]) - Number(a[1]));
  if (!builds.length) throw new Error(`没有找到 ${os}/${arch} 的 ffmpeg 正式版`);
  const base = `https://ffmpeg.martin-riedl.de/download/${os}/${arch}/${builds[0][1]}_${builds[0][2]}`;
  return { ffmpeg: `${base}/ffmpeg.zip`, ffprobe: `${base}/ffprobe.zip`, version: builds[0][2] };
}

const tmp = mkdtempSync(join(tmpdir(), "dmvfx-bin-"));
const plat = {
  "aarch64-apple-darwin": ["macos", "arm64"],
  "x86_64-apple-darwin": ["macos", "amd64"],
  "x86_64-unknown-linux-gnu": ["linux", "amd64"],
  "aarch64-unknown-linux-gnu": ["linux", "arm64"],
}[target];

if (plat) {
  const urls = await martinRiedl(...plat);
  console.log(`ffmpeg ${urls.version} for ${target}`);
  for (const name of ["ffmpeg", "ffprobe"]) {
    const zip = join(tmp, `${name}.zip`);
    await download(urls[name], zip);
    unzip(zip, join(tmp, name));
    install(findFile(join(tmp, name), name), name);
  }
} else if (target === "x86_64-pc-windows-msvc") {
  const zip = join(tmp, "ffmpeg-win.zip");
  await download("https://github.com/BtbN/FFmpeg-Builds/releases/download/latest/ffmpeg-n7.1-latest-win64-gpl-7.1.zip", zip);
  unzip(zip, join(tmp, "win"));
  install(findFile(join(tmp, "win"), "ffmpeg.exe"), "ffmpeg");
  install(findFile(join(tmp, "win"), "ffprobe.exe"), "ffprobe");
} else {
  throw new Error(`不支持的平台 ${target}`);
}

const dfTarget = target === "x86_64-unknown-linux-gnu" ? "x86_64-unknown-linux-musl" : target;
const df = join(tmp, `deep-filter${ext}`);
await download(`https://github.com/Rikorose/DeepFilterNet/releases/download/v${DEEP_FILTER_VERSION}/deep-filter-${DEEP_FILTER_VERSION}-${dfTarget}${ext}`, df);
install(df, "deep-filter");
if (!existsSync(join(outDir, `ffmpeg-${target}${ext}`))) process.exit(1);

// whisper.cpp speech recognition (built from source) and its model, bundled for offline use
const WHISPER_VERSION = "v1.9.6";
const MODEL = "ggml-small-q5_1.bin";
const wsrc = join(tmp, "whisper.cpp");
execSync(`git clone --depth 1 --branch ${WHISPER_VERSION} https://github.com/ggml-org/whisper.cpp "${wsrc}"`, { stdio: "inherit" });
const flags = ["-DCMAKE_BUILD_TYPE=Release", "-DBUILD_SHARED_LIBS=OFF", "-DWHISPER_BUILD_TESTS=OFF", "-DWHISPER_BUILD_SERVER=OFF", "-DGGML_NATIVE=OFF", "-DGGML_OPENMP=OFF"];
if (target.endsWith("apple-darwin")) {
  const arm = target.startsWith("aarch64");
  flags.push(`-DCMAKE_OSX_ARCHITECTURES=${arm ? "arm64" : "x86_64"}`, "-DCMAKE_OSX_DEPLOYMENT_TARGET=11.0");
  flags.push(arm ? "-DGGML_METAL=ON" : "-DGGML_METAL=OFF", "-DGGML_METAL_EMBED_LIBRARY=ON");
  if (!arm) flags.push("-DGGML_AVX=ON", "-DGGML_AVX2=ON", "-DGGML_FMA=ON", "-DGGML_F16C=ON");
} else if (target.startsWith("x86_64")) {
  flags.push("-DGGML_AVX=ON", "-DGGML_AVX2=ON", "-DGGML_FMA=ON", "-DGGML_F16C=ON");
}
execSync(`cmake -S "${wsrc}" -B "${wsrc}/build" ${flags.join(" ")}`, { stdio: "inherit" });
execSync(`cmake --build "${wsrc}/build" --config Release -j 8 --target whisper-cli`, { stdio: "inherit" });
install(findFile(join(wsrc, "build"), `whisper-cli${ext}`), "whisper-cli");

const modelDir = join(import.meta.dirname, "..", "src-tauri", "resources", "models");
mkdirSync(modelDir, { recursive: true });
if (!existsSync(join(modelDir, MODEL))) {
  await download(`https://huggingface.co/ggerganov/whisper.cpp/resolve/main/${MODEL}`, join(modelDir, MODEL));
}
