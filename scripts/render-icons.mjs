// Regenerates every raster icon from the SVG masters in
// apps/desktop/src-tauri/icons/source (ADR-0100).
// Usage: node scripts/render-icons.mjs (needs `pnpm install` for website/).
import { readFileSync, writeFileSync, mkdirSync } from 'node:fs';
import { createRequire } from 'node:module';
import { fileURLToPath } from 'node:url';
import path from 'node:path';

const root = path.join(path.dirname(fileURLToPath(import.meta.url)), '..');
// sharp comes with the website package; no extra dependency.
const sharp = createRequire(path.join(root, 'website/package.json'))('sharp');
const icons = path.join(root, 'apps/desktop/src-tauri/icons');

// Renders a master directly from the vector at size x size.
async function render(name, size) {
  const svg = readFileSync(path.join(icons, 'source', `${name}.svg`));
  const viewBox = Number(/viewBox="0 0 (\d+)/.exec(svg)[1]);
  return sharp(svg, { density: (72 * size) / viewBox }).ensureAlpha().png().toBuffer();
}

// Small sizes use the simplified drawing.
const appIcon = (size) => render(size <= 32 ? 'tray-logo' : 'logo', size);

function write(file, data) {
  const target = path.resolve(root, file);
  mkdirSync(path.dirname(target), { recursive: true });
  writeFileSync(target, data);
}

// Transparent padding around the logo; `scale` is the logo's share of the canvas.
async function padded(size, scale) {
  const inner = Math.round(size * scale);
  const before = Math.floor((size - inner) / 2);
  const after = size - inner - before;
  return sharp(await render(size <= 32 ? 'tray-logo' : 'logo', inner))
    .extend({ top: before, left: before, bottom: after, right: after, background: '#0000' })
    .png()
    .toBuffer();
}

// --- Web, website, source logo ------------------------------------------------
for (const file of [
  'apps/web/public/logo.png',
  'apps/desktop/public/logo.png',
  'website/src/assets/logo.png',
  'apps/desktop/src-tauri/icons/source-logo.png',
]) write(file, await render('logo', 624));

for (const app of ['website', 'apps/web', 'apps/desktop']) {
  write(`${app}/public/favicon.png`, await render('tray-logo', 64));
}

// --- App icons ----------------------------------------------------------------
const square = {
  '32x32': 32, '64x64': 64, '128x128': 128, '128x128@2x': 256, icon: 512,
  Square30x30Logo: 30, Square44x44Logo: 44, Square71x71Logo: 71, Square89x89Logo: 89,
  Square107x107Logo: 107, Square142x142Logo: 142, Square150x150Logo: 150,
  Square284x284Logo: 284, Square310x310Logo: 310, StoreLogo: 50,
};
for (const [name, size] of Object.entries(square)) {
  write(path.join(icons, `${name}.png`), await appIcon(size));
}

// iOS: opaque white background.
const ios = {
  '20x20@1x': 20, '20x20@2x': 40, '20x20@2x-1': 40, '20x20@3x': 60,
  '29x29@1x': 29, '29x29@2x': 58, '29x29@2x-1': 58, '29x29@3x': 87,
  '40x40@1x': 40, '40x40@2x': 80, '40x40@2x-1': 80, '40x40@3x': 120,
  '60x60@2x': 120, '60x60@3x': 180, '76x76@1x': 76, '76x76@2x': 152,
  '83.5x83.5@2x': 167, '512@2x': 1024,
};
for (const [name, size] of Object.entries(ios)) {
  const opaque = sharp(await appIcon(size)).flatten({ background: '#fff' }).ensureAlpha();
  write(path.join(icons, `ios/AppIcon-${name}.png`), await opaque.png().toBuffer());
}

// Android: [launcher size, adaptive foreground size].
const android = {
  mdpi: [48, 108], hdpi: [49, 162], xhdpi: [96, 216], xxhdpi: [144, 324], xxxhdpi: [192, 432],
};
for (const [density, [size, foreground]] of Object.entries(android)) {
  const dir = path.join(icons, `android/mipmap-${density}`);
  write(path.join(dir, 'ic_launcher.png'), await padded(size, 0.85));
  write(path.join(dir, 'ic_launcher_round.png'), await padded(size, 0.93));
  write(path.join(dir, 'ic_launcher_foreground.png'), await appIcon(foreground));
}

// --- ICO ----------------------------------------------------------------------
async function ico(sizes) {
  const images = await Promise.all(sizes.map(appIcon));
  const header = Buffer.alloc(6 + 16 * sizes.length);
  header.writeUInt16LE(1, 2);
  header.writeUInt16LE(sizes.length, 4);
  let offset = header.length;
  images.forEach((png, i) => {
    const entry = 6 + 16 * i;
    header.writeUInt8(sizes[i] % 256, entry); // 0 means 256
    header.writeUInt8(sizes[i] % 256, entry + 1);
    header.writeUInt16LE(1, entry + 4);
    header.writeUInt16LE(32, entry + 6);
    header.writeUInt32LE(png.length, entry + 8);
    header.writeUInt32LE(offset, entry + 12);
    offset += png.length;
  });
  return Buffer.concat([header, ...images]);
}
// 32 first: Windows/Tauri take the first entry as the default.
write(path.join(icons, 'icon.ico'), await ico([32, 16, 24, 48, 64, 256]));
write(path.join(icons, 'menu/root.ico'), await ico([16, 20, 24, 32, 48, 64]));

// --- ICNS ---------------------------------------------------------------------
// Run-length encoding of one colour channel (legacy is32/il32 entries).
function packChannel(data) {
  const out = [];
  let i = 0;
  const runAt = (p) => {
    let n = 1;
    while (n < 130 && p + n < data.length && data[p + n] === data[p]) n++;
    return n;
  };
  while (i < data.length) {
    const run = runAt(i);
    if (run >= 3) {
      out.push(run + 125, data[i]);
      i += run;
    } else {
      const start = i;
      while (i < data.length && i - start < 128 && runAt(i) < 3) i++;
      out.push(i - start - 1, ...data.subarray(start, i));
    }
  }
  return Buffer.from(out);
}

async function legacy(size) {
  const rgba = await sharp(await appIcon(size)).raw().toBuffer();
  const channel = (c) => Buffer.from({ length: size * size }, (_, p) => rgba[p * 4 + c]);
  return [Buffer.concat([0, 1, 2].map((c) => packChannel(channel(c)))), channel(3)];
}

const [rgb32, mask32] = await legacy(32);
const [rgb16, mask16] = await legacy(16);
const entries = [
  ['ic13', await appIcon(256)], ['ic12', await appIcon(64)], ['ic08', await appIcon(256)],
  ['ic07', await appIcon(128)], ['il32', rgb32], ['l8mk', mask32], ['is32', rgb16],
  ['s8mk', mask16], ['ic09', await appIcon(512)], ['ic14', await appIcon(512)],
  ['ic10', await appIcon(1024)], ['ic11', await appIcon(32)],
];
const chunk = (type, data) => {
  const head = Buffer.alloc(8);
  head.write(type, 0, 'ascii');
  head.writeUInt32BE(data.length + 8, 4);
  return Buffer.concat([head, data]);
};
write(path.join(icons, 'icon.icns'), chunk('icns', Buffer.concat(entries.map((e) => chunk(...e)))));

// --- Tray ---------------------------------------------------------------------
// Keep in step with apps/desktop/src-tauri/src/tray_icons.rs.
for (const name of ['logo', 'icon', 'syncing', 'conflict', 'offline']) {
  for (const size of [16, 20, 24, 32, 48]) {
    write(path.join(icons, `tray/${name}-${size}.png`), await render(`tray-${name}`, size));
  }
}

console.log('icons rendered');
