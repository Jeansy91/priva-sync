#!/usr/bin/env node
// Generates a flat GitHub Wiki from the Starlight docs (ADR-0092).
// Usage: node website/scripts/build-wiki.mjs <outDir>
// The Markdown under website/src/content/docs stays the single source; the
// output is never edited by hand. Plain Node ESM, no dependencies.
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const SITE = 'https://priva-sync.github.io/priva-sync/';
const REPO = 'https://github.com/priva-sync/priva-sync';
const BASE = '/priva-sync/';

const here = path.dirname(fileURLToPath(import.meta.url));
const docsRoot = path.resolve(here, '../src/content/docs');

const outArg = process.argv[2];
if (!outArg) {
  console.error('usage: node website/scripts/build-wiki.mjs <outDir>');
  process.exit(1);
}
const outDir = path.resolve(outArg);

const SECTIONS = [
  { dir: 'getting-started', en: 'Getting started', de: 'Erste Schritte' },
  { dir: 'admin', en: 'Administration', de: 'Administration' },
  { dir: 'guide', en: 'User guide', de: 'Benutzerhandbuch' },
  { dir: 'reference', en: 'Reference', de: 'Referenz' },
];

const ALERT = {
  note: 'NOTE',
  tip: 'TIP',
  caution: 'WARNING',
  warning: 'WARNING',
  danger: 'CAUTION',
};

let errors = 0;
const fail = (msg) => {
  console.error(`error: ${msg}`);
  errors++;
};
const warn = (msg) => console.warn(`warning: ${msg}`);

// ── helpers ────────────────────────────────────────────────────────────────

function walk(dir) {
  const out = [];
  for (const e of fs.readdirSync(dir, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) out.push(...walk(p));
    else if (/\.mdx?$/.test(e.name)) out.push(p);
  }
  return out;
}

const cap = (s) => s.split('-').map((w) => w.charAt(0).toUpperCase() + w.slice(1)).join('-');

// "de/admin/installation" -> "DE-Admin-Installation"
function wikiName(slug) {
  const parts = slug.split('/');
  const de = parts[0] === 'de';
  if (de) parts.shift();
  return (de ? 'DE-' : '') + parts.map(cap).join('-');
}

function parseFrontmatter(src, file) {
  const m = src.match(/^---\r?\n([\s\S]*?)\r?\n---\r?\n?/);
  if (!m) {
    fail(`${file}: missing frontmatter`);
    return { data: {}, body: src };
  }
  const data = {};
  let inSidebar = false;
  for (const line of m[1].split(/\r?\n/)) {
    const top = line.match(/^([A-Za-z]+):\s*(.*)$/);
    if (top) {
      inSidebar = top[1] === 'sidebar';
      if (!inSidebar) data[top[1]] = unquote(top[2]);
      continue;
    }
    const sub = line.match(/^\s+order:\s*(\d+)/);
    if (inSidebar && sub) data.order = Number(sub[1]);
  }
  return { data, body: src.slice(m[0].length) };
}

function unquote(v) {
  v = v.trim();
  if ((v.startsWith('"') && v.endsWith('"')) || (v.startsWith("'") && v.endsWith("'"))) {
    return v.slice(1, -1);
  }
  return v;
}

const attr = (tag, name) => {
  const m = tag.match(new RegExp(`\\b${name}\\s*=\\s*(?:"([^"]*)"|'([^']*)')`));
  return m ? (m[1] ?? m[2]) : undefined;
};

// Replace inline code spans with same-length placeholders so tag and
// expression detection ignores them.
const maskInline = (s) => s.replace(/`[^`]*`/g, (m) => 'x'.repeat(m.length));

// ── page collection ───────────────────────────────────────────────────────

const pages = [];
for (const file of walk(docsRoot)) {
  const rel = path.relative(docsRoot, file).split(path.sep).join('/');
  if (rel === 'index.mdx' || rel === 'de/index.mdx') continue;
  const slug = rel.replace(/\.mdx?$/, '');
  const { data, body } = parseFrontmatter(fs.readFileSync(file, 'utf8'), rel);
  if (!data.title) fail(`${rel}: missing title`);
  const parts = slug.split('/');
  const lang = parts[0] === 'de' ? 'de' : 'en';
  const section = lang === 'de' ? parts[1] : parts[0];
  pages.push({
    file, rel, slug, lang, section, body, mdx: file.endsWith('.mdx'),
    title: data.title ?? slug,
    description: data.description ?? '',
    order: data.order ?? 9999,
    name: wikiName(slug),
  });
}
const byName = new Map(pages.map((p) => [p.name, p]));
const knownNames = new Set(byName.keys());
knownNames.add('Home');
knownNames.add('DE-Home');

// ── images ────────────────────────────────────────────────────────────────

const images = new Map(); // source abs path -> output file name
const usedImageNames = new Map(); // name -> source
function registerImage(abs) {
  if (images.has(abs)) return images.get(abs);
  let name = path.basename(abs);
  if (usedImageNames.has(name) && usedImageNames.get(name) !== abs) {
    name = `${path.basename(path.dirname(abs))}-${name}`;
  }
  usedImageNames.set(name, abs);
  images.set(abs, name);
  return name;
}

// ── link rewriting ────────────────────────────────────────────────────────

function rewriteLinks(line, page) {
  // Images first, then plain links.
  line = line.replace(/(!?)\[([^\]]*)\]\(([^)\s]+)((?:\s+"[^"]*")?)\)/g, (all, bang, text, url, extra) => {
    if (bang) {
      if (/^[a-z]+:|^\/\//i.test(url)) return all;
      const abs = path.resolve(path.dirname(page.file), url);
      if (!fs.existsSync(abs)) {
        fail(`${page.rel}: image not found: ${url}`);
        return all;
      }
      return `![${text}](images/${registerImage(abs)}${extra})`;
    }
    if (url.startsWith(BASE)) {
      const [pathPart, hash = ''] = url.slice(BASE.length).split('#');
      const clean = pathPart.replace(/\/$/, '');
      let target;
      if (clean === '') target = 'Home';
      else if (clean === 'de') target = 'DE-Home';
      else target = wikiName(clean);
      if (!knownNames.has(target)) {
        warn(`${page.rel}: link to unknown wiki page, using website URL: ${url}`);
        return `[${text}](${SITE}${url.slice(BASE.length)}${extra})`;
      }
      return `[${text}](${target}${hash ? '#' + hash : ''}${extra})`;
    }
    return all;
  });
  return line;
}

// ── conversion ────────────────────────────────────────────────────────────

function convert(page) {
  const lines = page.body.replace(/\r\n/g, '\n').split('\n');
  const out = [];
  const stack = []; // open constructs: { kind, ... }
  let fence = null; // current fence marker
  const quoting = () => stack.some((s) => s.kind === 'quote');
  const emit = (l) => out.push(quoting() ? (l === '' ? '>' : `> ${l}`) : l);

  const unknownSeen = new Set();

  for (let i = 0; i < lines.length; i++) {
    let line = lines[i];
    const where = `${page.rel}:${i + 1}`;

    // inside code fence: copy verbatim
    const fm = line.match(/^\s*(```+|~~~+)/);
    if (fence) {
      emit(line);
      if (fm && fm[1][0] === fence[0] && fm[1].length >= fence.length) fence = null;
      continue;
    }
    if (fm) {
      fence = fm[1];
      emit(line);
      continue;
    }

    // imports
    if (/^import\s.+from\s+['"].+['"];?\s*$/.test(line)) continue;

    // :::type[title]
    let m = line.match(/^:::(\w+)(?:\[(.*)\])?\s*$/);
    if (m) {
      const type = ALERT[m[1].toLowerCase()];
      if (!type) {
        fail(`${where}: unknown aside type :::${m[1]}`);
        continue;
      }
      stack.push({ kind: 'quote', closer: ':::' });
      emit(`[!${type}]`);
      if (m[2]) emit(`**${m[2]}**`), emit('');
      continue;
    }
    if (line.trim() === ':::') {
      const top = stack[stack.length - 1];
      if (top?.closer === ':::') stack.pop();
      else warn(`${where}: stray ::: ignored`);
      continue;
    }

    // <Aside ...> (may be one-liner)
    m = line.match(/^\s*<Aside\b([^>]*)>(.*?)(<\/Aside>)?\s*$/);
    if (m) {
      const type = ALERT[(attr(m[1], 'type') ?? 'note').toLowerCase()];
      if (!type) {
        fail(`${where}: unknown Aside type`);
        continue;
      }
      const title = attr(m[1], 'title');
      stack.push({ kind: 'quote', closer: 'Aside' });
      emit(`[!${type}]`);
      if (title) emit(`**${title}**`), emit('');
      if (m[2].trim()) emit(m[2].trim());
      if (m[3]) stack.pop();
      continue;
    }
    if (/^\s*<\/Aside>\s*$/.test(line)) {
      const top = stack[stack.length - 1];
      if (top?.closer === 'Aside') stack.pop();
      continue;
    }

    // block components that only get their tags dropped
    if (/^\s*<\/?(Steps|Tabs|CardGrid)(\s[^>]*)?>\s*$/.test(line)) continue;

    // FileTree -> code block
    if (/^\s*<FileTree>\s*$/.test(line)) {
      emit('```text');
      stack.push({ kind: 'tree' });
      continue;
    }
    if (/^\s*<\/FileTree>\s*$/.test(line)) {
      // drop trailing blank lines inside the block
      while (out.length && (out[out.length - 1] === '' || out[out.length - 1] === '>')) out.pop();
      stack.pop();
      emit('```');
      continue;
    }
    if (stack.some((s) => s.kind === 'tree')) {
      if (line.trim() === '' && out[out.length - 1]?.startsWith('```')) continue;
      emit(line.replace(/^(\s*)[-*]\s+/, '$1'));
      continue;
    }

    // TabItem -> #### label, content dedented
    m = line.match(/^\s*<TabItem\b([^>]*)>\s*$/);
    if (m) {
      const label = attr(m[1], 'label');
      if (!label) fail(`${where}: TabItem without label`);
      if (out.length && out[out.length - 1] !== '') emit('');
      emit(`#### ${label ?? 'Tab'}`);
      emit('');
      const indent = (lines[i + 1] ?? '').match(/^\s*/)[0].length || (lines[i + 2] ?? '').match(/^\s*/)[0].length;
      stack.push({ kind: 'tab', indent: Math.min(indent, (line.match(/^\s*/)[0].length + 2)) });
      continue;
    }
    if (/^\s*<\/TabItem>\s*$/.test(line)) {
      stack.pop();
      continue;
    }

    // Card -> bold title
    m = line.match(/^\s*<Card\b([^>]*)>\s*$/);
    if (m) {
      const t = attr(m[1], 'title');
      emit(`**${t ?? ''}**`);
      emit('');
      stack.push({ kind: 'card' });
      continue;
    }
    if (/^\s*<\/Card>\s*$/.test(line)) {
      stack.pop();
      continue;
    }

    // inside a tab: dedent
    if (stack.some((s) => s.kind === 'card')) line = line.replace(/^ {1,4}/, '');
    const tab = stack.find((s) => s.kind === 'tab');
    if (tab && tab.indent > 0) {
      const lead = line.match(/^ */)[0].length;
      line = line.slice(Math.min(lead, tab.indent));
    }
    // fences inside tabs: need the fence detection on dedented line
    const fm2 = line.match(/^\s*(```+|~~~+)/);
    if (fm2) {
      fence = fm2[1];
      emit(rewriteLinks(line, page));
      continue;
    }

    // remaining inline checks (outside code)
    const masked = maskInline(line);
    const tags = masked.match(/<\/?[A-Z][A-Za-z0-9]*(?:\s[^>]*)?\/?>/g);
    if (tags) {
      for (const t of tags) {
        const name = t.match(/<\/?([A-Za-z0-9]+)/)[1];
        if (!unknownSeen.has(name)) {
          warn(`${where}: removing unknown component <${name}>`);
          unknownSeen.add(name);
        }
      }
      line = line.replace(/<\/?[A-Z][A-Za-z0-9]*(?:\s(?:[^>`]|`[^`]*`)*)?\/?>/g, (t) => {
        return masked.includes(t) ? '' : t;
      });
    }
    if (page.mdx && /[{}]/.test(maskInline(line))) {
      fail(`${where}: unsupported MDX expression outside code: ${line.trim()}`);
    }

    emit(rewriteLinks(line, page));
  }
  if (fence) fail(`${page.rel}: unclosed code fence`);
  if (stack.length) fail(`${page.rel}: unclosed component (${stack.map((s) => s.closer ?? s.kind).join(', ')})`);

  return out.join('\n').replace(/\n{3,}/g, '\n\n').trim() + '\n';
}

// ── output ────────────────────────────────────────────────────────────────

const GENERATED_NOTE = {
  en: '> This page is generated from [`website/src/content/docs`](' + REPO + '/tree/main/website/src/content/docs). Do not edit it in the wiki; propose changes by pull request.',
  de: '> Diese Seite wird aus [`website/src/content/docs`](' + REPO + '/tree/main/website/src/content/docs) erzeugt. Nicht im Wiki bearbeiten; Änderungen bitte per Pull Request vorschlagen.',
};

function sectionPages(lang, section) {
  return pages
    .filter((p) => p.lang === lang && p.section === section)
    .sort((a, b) => a.order - b.order || a.title.localeCompare(b.title));
}

function home(lang) {
  const en = lang === 'en';
  const lines = en
    ? [
        '# PrivaSync',
        '',
        'PrivaSync is self-hosted file sync with a Go server, a web interface and desktop clients. Your files stay plain files on your disk.',
        '',
        `- Website with the rendered handbook: ${SITE}`,
        `- Source code: ${REPO}`,
        '- Deutsch: [DE-Home](DE-Home)',
        '',
        '## Handbook',
        '',
      ]
    : [
        '# PrivaSync',
        '',
        'PrivaSync ist eine selbst gehostete Dateisynchronisation mit Go-Server, Weboberfläche und Desktop-Clients. Ihre Dateien bleiben ganz normale Dateien auf Ihrer Festplatte.',
        '',
        `- Website mit dem gerenderten Handbuch: ${SITE}de/`,
        `- Quellcode: ${REPO}`,
        '- English: [Home](Home)',
        '',
        '## Handbuch',
        '',
      ];
  for (const s of SECTIONS) {
    lines.push(`### ${en ? s.en : s.de}`, '');
    for (const p of sectionPages(lang, s.dir)) lines.push(`- [${p.title}](${p.name})`);
    lines.push('');
  }
  lines.push(
    '---',
    '',
    en
      ? `This wiki is generated from \`website/src/content/docs\` in the repository and overwritten on every release. Do not edit pages here; propose changes in that directory via pull request.`
      : `Dieses Wiki wird aus \`website/src/content/docs\` im Repository erzeugt und bei jedem Release überschrieben. Bitte nicht hier bearbeiten, sondern Änderungen in diesem Verzeichnis per Pull Request vorschlagen.`,
    '',
  );
  return lines.join('\n');
}

function sidebar() {
  const lines = [];
  for (const lang of ['en', 'de']) {
    const en = lang === 'en';
    lines.push(`**[${en ? 'English' : 'Deutsch'}](${en ? 'Home' : 'DE-Home'})**`, '');
    for (const s of SECTIONS) {
      lines.push(`*${en ? s.en : s.de}*`, '');
      for (const p of sectionPages(lang, s.dir)) lines.push(`- [${p.title}](${p.name})`);
      if (s.dir === 'reference') lines.push(`- [Releases](${REPO}/releases)`);
      lines.push('');
    }
  }
  return lines.join('\n');
}

// Convert everything first so errors surface before touching the output dir.
const rendered = pages.map((p) => {
  const body = convert(p);
  const intro = p.description ? `${p.description}\n\n` : '';
  const note = GENERATED_NOTE[p.lang];
  return { name: p.name, text: `# ${p.title}\n\n${intro}${body}\n${note}\n` };
});

if (errors) {
  console.error(`${errors} error(s); wiki not written.`);
  process.exit(1);
}

fs.mkdirSync(outDir, { recursive: true });
for (const e of fs.readdirSync(outDir)) {
  if (e === '.git') continue;
  fs.rmSync(path.join(outDir, e), { recursive: true, force: true });
}
for (const r of rendered) fs.writeFileSync(path.join(outDir, `${r.name}.md`), r.text);
fs.writeFileSync(path.join(outDir, 'Home.md'), home('en'));
fs.writeFileSync(path.join(outDir, 'DE-Home.md'), home('de'));
fs.writeFileSync(path.join(outDir, '_Sidebar.md'), sidebar());
fs.writeFileSync(
  path.join(outDir, '_Footer.md'),
  'Generated from `website/src/content/docs` – do not edit here. / Erzeugt aus `website/src/content/docs` – nicht hier bearbeiten.\n',
);
if (images.size) {
  fs.mkdirSync(path.join(outDir, 'images'), { recursive: true });
  for (const [abs, name] of [...images].sort((a, b) => a[1].localeCompare(b[1]))) {
    fs.copyFileSync(abs, path.join(outDir, 'images', name));
  }
}
console.log(`wiki: ${rendered.length} pages, ${images.size} images -> ${outDir}`);
