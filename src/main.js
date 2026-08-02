/* ══════════════════════════════════════════════════
   ULTIMATE CONVERTER — Frontend Logic
   ══════════════════════════════════════════════════ */

const { invoke } = window.__TAURI__.core;
const { listen }  = window.__TAURI__.event;

// ── File-type tables ───────────────────────────────────
const IMAGE_EXTS    = new Set(['png','jpg','jpeg','webp','tiff','tif','bmp','gif','heic','avif','ico']);
const VIDEO_EXTS    = new Set(['mp4','mkv','mov','avi','webm','m4v','flv','wmv','3gp','ts']);
const AUDIO_EXTS    = new Set(['mp3','wav','flac','aac','ogg','m4a','wma','opus','ape']);
const DOCUMENT_EXTS = new Set(['docx','doc','xlsx','xls','pptx','ppt','odt','ods','odp','pdf','rtf','txt','md','html']);
const EBOOK_EXTS    = new Set(['epub','mobi','azw','azw3','fb2','lit','pdb','cbz','cbr','lrf']);
const ARCHIVE_EXTS  = new Set(['zip','7z','rar','tar','gz','tgz','bz2','xz','iso','cab','wim']);

const FORMAT_OPTIONS = {
  image:    ['webp','png','jpg','tiff','bmp','gif'],
  video:    ['mp4','mkv','mov','avi','webm','gif'],
  audio:    ['mp3','wav','flac','aac','ogg','m4a'],
  document: ['pdf','docx','txt'],
  ebook:    ['epub','mobi','azw3','pdf','txt','docx'],
  // 7-Zip reads far more formats than it can write; these are the writable ones.
  archive:  ['zip','7z','tar'],
};

/* ── Conversion options schema ──────────────────────────────
   Every option a format supports is declared here, and the UI builds itself
   from it. Adding an engine means adding entries to this table plus a reader
   on the Rust side — not another special case in buildFileItem().

   Each spec: { key, label, type, ... , default }
     range  — min, max, step, unit
     select — choices: [{ value, label }]
     toggle — boolean

   Values are sent to the backend as a flat string map, so a new option needs
   no IPC signature change. */

const RESIZE_CHOICES = [
  { value: 'original', label: 'Original size' },
  { value: '75',       label: '75%' },
  { value: '50',       label: '50%' },
  { value: '25',       label: '25%' },
  { value: '1920',     label: 'Fit 1920px' },
  { value: '1280',     label: 'Fit 1280px' },
  { value: '640',      label: 'Fit 640px' },
];

const SCALE_CHOICES = [
  { value: 'original', label: 'Original' },
  { value: '2160',     label: '4K (2160p)' },
  { value: '1080',     label: '1080p' },
  { value: '720',      label: '720p' },
  { value: '480',      label: '480p' },
];

// Slower presets buy smaller files at the same visual quality.
const PRESET_CHOICES = [
  { value: 'veryfast', label: 'Very fast' },
  { value: 'fast',     label: 'Fast' },
  { value: 'medium',   label: 'Balanced' },
  { value: 'slow',     label: 'Slow (smaller)' },
];

const AUDIO_BITRATE_CHOICES = [
  { value: '320', label: '320 kbps' },
  { value: '256', label: '256 kbps' },
  { value: '192', label: '192 kbps' },
  { value: '128', label: '128 kbps' },
];

const QUALITY_OPT = {
  key: 'quality', label: 'Quality', type: 'range',
  min: 1, max: 100, step: 1, default: 90,
};

const IMAGE_OPTS = [
  QUALITY_OPT,
  { key: 'resize', label: 'Resize', type: 'select', choices: RESIZE_CHOICES, default: 'original' },
  // Strips EXIF, including GPS coordinates and camera serial numbers.
  { key: 'strip', label: 'Remove metadata', type: 'toggle', default: false },
];

const VIDEO_OPTS = [
  QUALITY_OPT,
  { key: 'scale',  label: 'Resolution', type: 'select', choices: SCALE_CHOICES,  default: 'original' },
  { key: 'preset', label: 'Encoding',   type: 'select', choices: PRESET_CHOICES, default: 'medium' },
  { key: 'mute',   label: 'Remove audio', type: 'toggle', default: false },
];

// GIF has no bitrate or codec — frame rate and width are what actually decide
// quality and file size, so those are the controls it gets.
const GIF_OPTS = [
  { key: 'fps', label: 'Frame rate', type: 'select', default: '12', choices: [
    { value: '24', label: '24 fps (smooth)' },
    { value: '20', label: '20 fps' },
    { value: '15', label: '15 fps' },
    { value: '12', label: '12 fps (balanced)' },
    { value: '10', label: '10 fps' },
    { value: '8',  label: '8 fps (smallest)' },
  ]},
  { key: 'width', label: 'Width', type: 'select', default: '800', choices: [
    { value: 'original', label: 'Original' },
    { value: '1280',     label: '1280 px' },
    { value: '1000',     label: '1000 px' },
    { value: '800',      label: '800 px (README)' },
    { value: '640',      label: '640 px' },
    { value: '480',      label: '480 px' },
  ]},
  { key: 'loop', label: 'Loop forever', type: 'toggle', default: true },
];

// 7-Zip's -mx scale: 0 stores without compressing, 9 squeezes hardest.
const ARCHIVE_OPTS = [
  { key: 'level', label: 'Compression', type: 'select', default: '5', choices: [
    { value: '0', label: 'Store (no compression)' },
    { value: '1', label: 'Fast' },
    { value: '5', label: 'Normal' },
    { value: '9', label: 'Maximum (slowest)' },
  ]},
];

const LOSSY_AUDIO_OPTS = [
  { key: 'abr', label: 'Bitrate', type: 'select', choices: AUDIO_BITRATE_CHOICES, default: '256' },
];

// Lossless targets deliberately expose nothing — a quality slider there would
// be a lie.
const OPTIONS_BY_FORMAT = {
  png: [IMAGE_OPTS[1], IMAGE_OPTS[2]], // PNG is lossless: resize and strip only
  jpg: IMAGE_OPTS, webp: IMAGE_OPTS, tiff: IMAGE_OPTS, bmp: IMAGE_OPTS,

  mp4: VIDEO_OPTS, mkv: VIDEO_OPTS, mov: VIDEO_OPTS, webm: VIDEO_OPTS, avi: VIDEO_OPTS,

  mp3: LOSSY_AUDIO_OPTS, aac: LOSSY_AUDIO_OPTS, m4a: LOSSY_AUDIO_OPTS, ogg: LOSSY_AUDIO_OPTS,
  flac: [], wav: [],

  zip: ARCHIVE_OPTS, '7z': ARCHIVE_OPTS, tar: ARCHIVE_OPTS,

  // Calibre decides layout from the target format; there is nothing useful to
  // expose here yet.
  epub: [], mobi: [], azw3: [],

  pdf: [], docx: [], txt: [],
};

/* The language a scanned page is printed in cannot be guessed from the file,
   and getting it wrong produces confident gibberish rather than an error — so
   it belongs next to the conversion, not buried in Settings. Choices come from
   the language packs Tesseract actually has. */
function ocrLanguageOption() {
  const installed = state.ocrLanguages.length ? state.ocrLanguages : ['eng'];
  return {
    key: 'ocrLang',
    label: 'Scanned text language',
    type: 'select',
    default: installed.includes(state.ocrLang) ? state.ocrLang : installed[0],
    choices: installed.map(code => ({
      value: code,
      label: OCR_LANG_NAMES[code] || code,
    })),
  };
}

function getOptionSpecs(category, outputFormat, ext) {
  // GIF is two different jobs depending on the source: an animation built by
  // FFmpeg from video, or a single still converted by ImageMagick.
  if (outputFormat === 'gif') {
    return category === 'video' ? GIF_OPTS : IMAGE_OPTS;
  }
  // A PDF becoming text may need OCR, and only the user knows the language.
  if (ext === 'pdf' && outputFormat === 'txt') {
    return [ocrLanguageOption()];
  }
  const specs = OPTIONS_BY_FORMAT[outputFormat];
  if (specs) return specs;
  // Unknown target: fall back to whatever the category generally supports.
  if (category === 'image') return IMAGE_OPTS;
  if (category === 'video') return VIDEO_OPTS;
  return [];
}

/** Option values for a file, defaults filled in for anything unset. */
function resolveOptions(file) {
  const specs  = getOptionSpecs(file.category, file.outputFormat, file.ext);
  const values = {};
  for (const spec of specs) {
    const current = file.options?.[spec.key];
    values[spec.key] = current !== undefined ? current : spec.default;
  }
  return values;
}

const CATEGORY_ICONS = {
  image: '🖼️', video: '🎬', audio: '🎵', document: '📄',
  ebook: '📚', archive: '🗜️', unknown: '📎',
};

const ENGINE_INFO = [
  {
    key: 'imagemagick',
    name: 'ImageMagick',
    icon: '🖼️',
    description: 'Converts images between 200+ formats. Powers PNG, JPG, WebP, TIFF, BMP, GIF, HEIC and more.',
    formats: 'PNG · JPG · WebP · TIFF · BMP · GIF · HEIC',
    installUrl: 'https://imagemagick.org/script/download.php#windows',
  },
  {
    key: 'ffmpeg',
    name: 'FFmpeg',
    icon: '🎬',
    description: 'Industry-standard tool for video and audio conversion. Supports virtually every media format.',
    formats: 'MP4 · MKV · MOV · AVI · MP3 · WAV · FLAC · AAC · OGG',
    installUrl: 'https://www.gyan.dev/ffmpeg/builds/',
  },
  {
    key: 'libreoffice',
    name: 'LibreOffice',
    icon: '📄',
    description: 'Converts office documents to PDF and other formats using headless mode.',
    formats: 'DOCX · XLSX · PPTX · ODP · ODT · PDF · RTF',
    installUrl: 'https://www.libreoffice.org/download/download-libreoffice/',
  },
  {
    key: 'pandoc',
    name: 'Pandoc',
    icon: '📝',
    description: 'Universal markup converter for Markdown, HTML, DOCX, EPUB, and LaTeX.',
    formats: 'MD · HTML · DOCX · EPUB · LaTeX · RST · TXT',
    installUrl: 'https://pandoc.org/installing.html',
  },
  {
    key: 'poppler',
    name: 'Poppler',
    icon: '📕',
    description: 'Extracts text from PDFs and renders their pages to images for OCR. LibreOffice cannot do either — it opens PDFs in Draw, which has no text export.',
    formats: 'PDF → TXT · PDF → image (for OCR)',
    installUrl: 'https://github.com/oschwartz10612/poppler-windows/releases',
  },
  {
    key: 'calibre',
    name: 'Calibre',
    icon: '📚',
    description: 'Converts e-books between EPUB, MOBI, AZW3 and more via its ebook-convert tool. Cannot open DRM-protected books.',
    formats: 'EPUB · MOBI · AZW3 · FB2 · CBZ → EPUB · MOBI · AZW3 · PDF · TXT',
    installUrl: 'https://calibre-ebook.com/download_windows',
  },
  {
    key: 'sevenzip',
    name: '7-Zip',
    icon: '🗜️',
    description: 'Reads ZIP, RAR, 7z, TAR, ISO and more. Writes ZIP, 7z and TAR — RAR and ISO are read-only formats.',
    formats: 'ZIP · RAR · 7z · TAR · GZ · ISO → ZIP · 7z · TAR',
    installUrl: 'https://www.7-zip.org/download.html',
  },
  {
    key: 'tesseract',
    name: 'Tesseract OCR',
    icon: '🔍',
    description: 'Reads text from scanned PDFs that contain no text layer. Runs fully offline. Needs one language pack per script — the Settings page shows exactly which folder to drop .traineddata files into (no admin needed).',
    formats: 'Scanned PDF → TXT',
    installUrl: 'https://github.com/UB-Mannheim/tesseract/wiki',
  },
];

// ── App State ──────────────────────────────────────────
const state = {
  currentPage:   'convert',
  files:         [],   // FileEntry[]
  jobs:          [],   // Job[]
  outputFolder:  null, // null = same as input
  defaultQuality: 90,
  engineStatus:  {},
  ocrLang:       'eng',
  ocrLanguages:  [],
};

// Language codes Tesseract reports are opaque; show readable names where known.
const OCR_LANG_NAMES = {
  ara: 'Arabic', eng: 'English', fra: 'French', deu: 'German', spa: 'Spanish',
  ita: 'Italian', por: 'Portuguese', rus: 'Russian', tur: 'Turkish',
  fas: 'Persian', urd: 'Urdu', heb: 'Hebrew', hin: 'Hindi',
  chi_sim: 'Chinese (Simplified)', chi_tra: 'Chinese (Traditional)',
  jpn: 'Japanese', kor: 'Korean', nld: 'Dutch', pol: 'Polish',
  osd: 'Orientation detection',
};

// ── Utility helpers ────────────────────────────────────
function uuid() {
  return crypto.randomUUID ? crypto.randomUUID() : Math.random().toString(36).slice(2);
}

/* Escape anything user-controlled before it reaches innerHTML.
   Filenames are untrusted input — a file called `<img onerror=...>` would
   otherwise get script access to the Tauri invoke() bridge. */
function esc(value) {
  return String(value ?? '')
    .replace(/&/g, '&amp;')
    .replace(/</g, '&lt;')
    .replace(/>/g, '&gt;')
    .replace(/"/g, '&quot;')
    .replace(/'/g, '&#39;');
}

function parsePath(path) {
  const normalized = path.replace(/\\/g, '/');
  const parts = normalized.split('/');
  const name = parts[parts.length - 1] || path;
  const dotIdx = name.lastIndexOf('.');
  const ext = dotIdx > 0 ? name.slice(dotIdx + 1).toLowerCase() : '';
  return { name, ext };
}

function getCategory(ext) {
  // E-books and archives come first: EPUB and CBZ are ZIP containers, so
  // whichever set is checked first decides, and the specific one must win.
  if (EBOOK_EXTS.has(ext))    return 'ebook';
  if (ARCHIVE_EXTS.has(ext))  return 'archive';
  if (IMAGE_EXTS.has(ext))    return 'image';
  if (VIDEO_EXTS.has(ext))    return 'video';
  if (AUDIO_EXTS.has(ext))    return 'audio';
  if (DOCUMENT_EXTS.has(ext)) return 'document';
  return 'unknown';
}

/* Targets that are actually reachable for this input.
   A PDF can only become text: LibreOffice opens PDFs in Draw, which has no
   text-document export, so offering DOCX here would guarantee a failure. */
function getFormatOptions(category, ext) {
  if (ext === 'pdf') return ['txt'];
  return FORMAT_OPTIONS[category] || [];
}

function getDefaultOutputFormat(category, ext) {
  const opts = getFormatOptions(category, ext);
  // Pick first option that isn't the same as the input extension
  return opts.find(f => f !== ext) || opts[0] || '';
}

function showToast(msg, type = 'info', ms = 3500) {
  const container = document.getElementById('toast-container');
  const el = document.createElement('div');
  el.className = `toast ${type}`;
  el.textContent = msg;
  container.appendChild(el);
  // Trigger transition
  requestAnimationFrame(() => { requestAnimationFrame(() => el.classList.add('show')); });
  setTimeout(() => {
    el.classList.remove('show');
    setTimeout(() => el.remove(), 350);
  }, ms);
}

function updateQueueBadge() {
  const pending = state.jobs.filter(
    j => j.status === 'pending' || ACTIVE_STATUSES.includes(j.status)
  ).length;

  // "Cancel All" only exists while there is something to cancel.
  const toolbar = document.getElementById('queue-toolbar');
  if (toolbar) toolbar.style.display = pending > 0 ? 'flex' : 'none';
  const badge = document.getElementById('queue-badge');
  if (pending > 0) {
    badge.textContent = pending;
    badge.style.display = 'inline-flex';
  } else {
    badge.style.display = 'none';
  }
}

// ── Navigation ─────────────────────────────────────────
function navigateTo(page) {
  document.querySelectorAll('.page').forEach(p => p.classList.remove('active'));
  document.querySelectorAll('.nav-item').forEach(n => n.classList.remove('active'));
  const pageEl = document.getElementById(`page-${page}`);
  const navEl  = document.getElementById(`nav-${page}`);
  if (pageEl) pageEl.classList.add('active');
  if (navEl)  navEl.classList.add('active');
  state.currentPage = page;

  if (page === 'engines') loadEngineStatus();
}

document.querySelectorAll('.nav-item').forEach(el => {
  el.addEventListener('click', (e) => {
    e.preventDefault();
    navigateTo(el.dataset.page);
  });
});

// ── File Handling ───────────────────────────────────────
function handleFilePaths(paths) {
  const newFiles = [];
  for (const path of paths) {
    const { name, ext } = parsePath(path);
    const category = getCategory(ext);
    if (category === 'unknown') {
      showToast(`Unsupported file: ${name}`, 'warning');
      continue;
    }
    // Avoid duplicates
    if (state.files.some(f => f.path === path)) continue;

    newFiles.push({
      id:           uuid(),
      path,
      name,
      ext,
      category,
      outputFormat: getDefaultOutputFormat(category, ext),
      options:      { quality: state.defaultQuality },
    });
  }

  if (newFiles.length === 0) return;
  state.files.push(...newFiles);
  renderFileList();

  // If on a different page, navigate to Convert
  if (state.currentPage !== 'convert') navigateTo('convert');
}

// ── File List Rendering ─────────────────────────────────
function renderFileList() {
  const wrap  = document.getElementById('file-list-wrap');
  const list  = document.getElementById('file-list');
  const actions = document.getElementById('convert-actions');
  const countLabel = document.getElementById('file-count-label');

  if (state.files.length === 0) {
    wrap.style.display   = 'none';
    actions.style.display = 'none';
    return;
  }

  wrap.style.display    = 'block';
  actions.style.display = 'flex';
  countLabel.textContent = state.files.length;
  list.innerHTML = '';

  for (const file of state.files) {
    list.appendChild(buildFileItem(file));
  }
}

function buildFileItem(file) {
  const formats = getFormatOptions(file.category, file.ext);
  const icon    = CATEGORY_ICONS[file.category];
  const div     = document.createElement('div');
  div.className  = 'file-item';
  div.dataset.id = file.id;

  const safeName = esc(file.name);

  div.innerHTML = `
    <div class="file-item-icon">${icon}</div>
    <div class="file-item-info">
      <div class="file-item-name" title="${safeName}">${safeName}</div>
      <div class="file-item-meta">${esc(file.ext.toUpperCase())} · ${esc(file.category)}</div>
    </div>
    <div class="file-item-controls">
      <select class="format-select" aria-label="Output format for ${safeName}">
        ${formats.map(f => `<option value="${esc(f)}"${f === file.outputFormat ? ' selected' : ''}>${esc(f.toUpperCase())}</option>`).join('')}
      </select>
    </div>
    <button class="remove-file-btn" aria-label="Remove ${safeName}">
      <svg viewBox="0 0 20 20" fill="currentColor" width="14" height="14">
        <path fill-rule="evenodd" d="M4.293 4.293a1 1 0 011.414 0L10 8.586l4.293-4.293a1 1 0 111.414 1.414L11.414 10l4.293 4.293a1 1 0 01-1.414 1.414L10 11.414l-4.293 4.293a1 1 0 01-1.414-1.414L8.586 10 4.293 5.707a1 1 0 010-1.414z" clip-rule="evenodd"/>
      </svg>
    </button>
    <div class="file-item-options"></div>
  `;

  renderOptionControls(div, file);

  div.querySelector('.format-select').addEventListener('change', (e) => {
    file.outputFormat = e.target.value;
    // A different target exposes a different set of options.
    renderOptionControls(div, file);
  });

  div.querySelector('.remove-file-btn').addEventListener('click', () => {
    state.files = state.files.filter(f => f.id !== file.id);
    renderFileList();
  });

  return div;
}

/** Build the option controls for a file's current target format. */
function renderOptionControls(itemEl, file) {
  const host  = itemEl.querySelector('.file-item-options');
  const specs = getOptionSpecs(file.category, file.outputFormat, file.ext);
  const values = resolveOptions(file);

  // Drop values that no longer apply, so a stale option can't reach the backend.
  file.options = { ...values };

  host.innerHTML = '';
  if (specs.length === 0) {
    host.style.display = 'none';
    return;
  }
  host.style.display = 'flex';

  for (const spec of specs) {
    host.appendChild(buildOptionControl(spec, file, values[spec.key]));
  }
}

function buildOptionControl(spec, file, value) {
  const wrap = document.createElement('label');
  wrap.className = `opt opt-${esc(spec.type)}`;

  const id = `opt-${file.id}-${spec.key}`;

  if (spec.type === 'range') {
    wrap.innerHTML = `
      <span class="opt-label">${esc(spec.label)}</span>
      <input type="range" id="${esc(id)}" min="${Number(spec.min)}" max="${Number(spec.max)}"
             step="${Number(spec.step)}" value="${Number(value)}">
      <span class="opt-value">${Number(value)}</span>
    `;
    const input = wrap.querySelector('input');
    const out   = wrap.querySelector('.opt-value');
    input.addEventListener('input', () => {
      file.options[spec.key] = parseInt(input.value, 10);
      out.textContent = input.value;
    });
  } else if (spec.type === 'select') {
    wrap.innerHTML = `
      <span class="opt-label">${esc(spec.label)}</span>
      <select id="${esc(id)}" class="opt-select">
        ${spec.choices.map(c =>
          `<option value="${esc(c.value)}"${String(c.value) === String(value) ? ' selected' : ''}>${esc(c.label)}</option>`
        ).join('')}
      </select>
    `;
    const select = wrap.querySelector('select');
    select.addEventListener('change', () => { file.options[spec.key] = select.value; });
  } else if (spec.type === 'toggle') {
    wrap.innerHTML = `
      <input type="checkbox" id="${esc(id)}"${value ? ' checked' : ''}>
      <span class="opt-label">${esc(spec.label)}</span>
    `;
    const box = wrap.querySelector('input');
    box.addEventListener('change', () => { file.options[spec.key] = box.checked; });
  }

  return wrap;
}

// ── Queue Rendering ─────────────────────────────────────
const STATUS_LABELS = {
  pending: 'Pending', converting: 'Converting…', ocr: 'Reading text…',
  done: 'Done', error: 'Error', cancelled: 'Cancelled',
};

// Statuses that mean work is still in flight.
const ACTIVE_STATUSES = ['converting', 'ocr'];

async function openContainingFolder(filePath) {
  const folder = filePath.substring(0, Math.max(filePath.lastIndexOf('/'), filePath.lastIndexOf('\\')));
  try { await invoke('open_folder', { path: folder }); }
  catch (err) { showToast(`Could not open folder: ${err}`, 'error'); }
}

function buildQueueItem(job) {
  const div = document.createElement('div');
  div.className  = `queue-item status-${job.status}`;
  div.id         = `job-${job.id}`;
  div.dataset.status = job.status;

  const inputName = esc(parsePath(job.inputPath).name);
  const labels = STATUS_LABELS;
  const pct    = Math.round(job.percent || 0);
  const isFull = !ACTIVE_STATUSES.includes(job.status) && job.status !== 'pending';

  const openFolder = job.status === 'done' && job.outputPath
    ? `<button class="btn-ghost btn-xs open-folder-btn" data-path="${esc(job.outputPath)}">Open Folder</button>`
    : '';

  // Queued jobs are cancellable too — they simply never start.
  const cancelBtn = ACTIVE_STATUSES.includes(job.status) || job.status === 'pending'
    ? `<button class="btn-ghost btn-xs danger cancel-job-btn">Cancel</button>`
    : '';

  const errorMsg = job.status === 'error' && job.error
    ? `<div class="job-error" title="${esc(job.error)}">${esc(job.error)}</div>`
    : '';

  div.innerHTML = `
    <div class="job-file-info">
      <div class="job-name" title="${inputName}">${inputName}</div>
      <div class="job-format">→ ${esc((job.outputFormat || '').toUpperCase())}<span class="job-detail"></span></div>
      ${errorMsg}
    </div>
    <div class="job-progress-wrap">
      <div class="progress-track">
        <div class="progress-bar ${isFull ? 'full' : ''}" style="width:${pct}%"></div>
      </div>
      <span class="job-percent">${pct}%</span>
    </div>
    <div class="job-status-col">
      <span class="status-badge ${esc(job.status)}">${esc(labels[job.status] || job.status)}</span>
      ${cancelBtn}
      ${openFolder}
    </div>
  `;

  div.querySelector('.open-folder-btn')?.addEventListener('click', (e) => {
    openContainingFolder(e.target.dataset.path);
  });

  div.querySelector('.cancel-job-btn')?.addEventListener('click', () => requestCancel(job));

  return div;
}

/* Ask the backend to stop a job. The status is not changed here — the running
   conversion decides how to finish, and an OCR run that has already read some
   pages still writes them out and reports success. */
async function requestCancel(job) {
  job.cancelRequested = true;
  updateJobUI(job);
  try {
    await invoke('cancel_job', { jobId: job.id });
  } catch (err) {
    showToast(`Could not cancel: ${err}`, 'error');
  }
}

/* Update the existing node in place rather than replacing it.
   Rebuilding the element on every progress tick restarted its slide-in
   animation twice a second — that was the visible twitching — and reset the
   progress bar's width transition so it jumped instead of sliding. */
function updateJobUI(job) {
  const el = document.getElementById(`job-${job.id}`);

  if (!el) {
    document.getElementById('queue-empty')?.remove();
    document.getElementById('queue-list').prepend(buildQueueItem(job));
    updateQueueBadge();
    return;
  }

  const pct    = Math.round(job.percent || 0);
  const isFull = !ACTIVE_STATUSES.includes(job.status) && job.status !== 'pending';

  // Hot path: runs on every progress event, touches only what changed.
  const bar = el.querySelector('.progress-bar');
  bar.style.width = `${pct}%`;
  bar.classList.toggle('full', isFull);
  el.querySelector('.job-percent').textContent = `${pct}%`;

  // Long OCR jobs report "12 / 1200 pages" so a slow run reads as progress
  // rather than as a hang.
  const detailEl = el.querySelector('.job-detail');
  if (detailEl) detailEl.textContent = job.detail ? ` · ${job.detail}` : '';

  // Cancelling is not instant — an OCR run finishes its current page first —
  // so show that the request landed rather than leaving the button live.
  const cancelEl = el.querySelector('.cancel-job-btn');
  if (cancelEl && job.cancelRequested) {
    cancelEl.textContent = 'Stopping…';
    cancelEl.disabled    = true;
  }

  // Styling changes only on a status transition (a few times per job).
  const statusChanged = el.dataset.status !== job.status;
  if (statusChanged) {
    el.dataset.status = job.status;

    el.classList.remove(
    'status-pending', 'status-converting', 'status-ocr',
    'status-done', 'status-error', 'status-cancelled'
  );
    el.classList.add(`status-${job.status}`);

    const badge = el.querySelector('.status-badge');
    badge.className   = `status-badge ${job.status}`;
    badge.textContent = STATUS_LABELS[job.status] || job.status;
  }

  // Checked on every call, not just on transition: the backend reports "done"
  // at 100% before convert_file returns, so outputPath and error arrive after
  // the status has already changed.
  if (job.status === 'done' && job.outputPath && !el.querySelector('.open-folder-btn')) {
    const btn = document.createElement('button');
    btn.className   = 'btn-ghost btn-xs open-folder-btn';
    btn.textContent = 'Open Folder';
    btn.addEventListener('click', () => openContainingFolder(job.outputPath));
    el.querySelector('.job-status-col').appendChild(btn);
  }

  if (job.status === 'error' && job.error && !el.querySelector('.job-error')) {
    const msg = document.createElement('div');
    msg.className   = 'job-error';
    msg.title       = job.error;
    msg.textContent = job.error;
    el.querySelector('.job-file-info').appendChild(msg);
  }

  if (statusChanged) updateQueueBadge();
}

// ── Conversion Logic ────────────────────────────────────
async function convertAll() {
  if (state.files.length === 0) return;

  // Build jobs from current file list
  const jobs = state.files.map(file => ({
    id:           uuid(),
    inputPath:    file.path,
    outputFormat: file.outputFormat,
    options:      resolveOptions(file),
    status:       'pending',
    percent:      0,
    error:        null,
    outputPath:   null,
  }));

  // Add to global jobs
  jobs.forEach(j => state.jobs.unshift(j));

  // Clear file list and navigate to queue
  state.files = [];
  renderFileList();
  navigateTo('queue');

  // Initial render for all new jobs
  jobs.forEach(j => updateJobUI(j));

  // Run sequentially (simple; can parallelise later)
  for (const job of jobs) {
    await runConversion(job);
  }
}

async function runConversion(job) {
  // Cancelled while queued: it never starts, so the backend never hears of it.
  if (job.cancelRequested) {
    job.status = 'cancelled';
    updateJobUI(job);
    return;
  }

  job.status  = 'converting';
  job.percent = 0;
  updateJobUI(job);

  try {
    const outputPath = await invoke('convert_file', {
      input:        job.inputPath,
      outputFormat: job.outputFormat,
      outputDir:    state.outputFolder || null,
      // Flat string map: adding an option never changes this call.
      options:      Object.fromEntries(
        Object.entries(job.options || {}).map(([k, v]) => [k, String(v)])
      ),
      jobId:        job.id,
      // Per-file choice wins; the Settings value is only the default.
      ocrLang:      job.options?.ocrLang || state.ocrLang,
    });
    job.status     = 'done';
    job.percent    = 100;
    job.outputPath = outputPath;

    // Cancelling an OCR run still produces a file containing the pages that
    // were read, so say that rather than claiming a complete conversion.
    if (job.cancelRequested) {
      job.detail = 'stopped early — partial output saved';
      showToast(`Stopped early — saved what was read of ${parsePath(job.inputPath).name}`, 'info', 5000);
    } else {
      showToast(`✅ ${parsePath(job.inputPath).name} converted!`, 'success');
    }
  } catch (err) {
    const message = String(err);
    // A cancelled job is a user decision, not a failure — don't dress it up
    // in red as though something went wrong.
    if (job.cancelRequested || message.includes('Cancelled')) {
      job.status = 'cancelled';
      job.error  = null;
      showToast(`Cancelled ${parsePath(job.inputPath).name}`, 'info');
    } else {
      job.status = 'error';
      job.error  = message;
      showToast(`❌ ${parsePath(job.inputPath).name}: ${err}`, 'error', 5000);
    }
  }

  updateJobUI(job);
}

// ── Engine Status ───────────────────────────────────────
async function loadEngineStatus() {
  const grid = document.getElementById('engines-grid');
  grid.innerHTML = '<div class="engines-loading">Checking installed engines…</div>';

  try {
    const status = await invoke('get_engine_status');
    state.engineStatus = status;
    renderEnginesGrid(status);

    const missingCount = ENGINE_INFO.filter(e => !status[e.key]).length;
    const badge = document.getElementById('engines-badge');
    if (missingCount > 0) {
      badge.textContent = missingCount;
      badge.style.display = 'inline-flex';
    } else {
      badge.style.display = 'none';
    }
  } catch (err) {
    grid.innerHTML = `<div class="engines-loading" style="color:var(--danger)">Failed to check engines: ${err}</div>`;
  }
}

function renderEnginesGrid(status) {
  const grid = document.getElementById('engines-grid');
  grid.innerHTML = '';

  for (const engine of ENGINE_INFO) {
    const found = !!status[engine.key];
    const path  = status[`${engine.key}_path`] || '';

    const card = document.createElement('div');
    card.className = `engine-card ${found ? 'found' : 'missing'}`;

    card.innerHTML = `
      <div class="engine-header">
        <span class="engine-emoji">${engine.icon}</span>
        <div class="engine-name-wrap">
          <div class="engine-name">${engine.name}</div>
          <div class="engine-status-badge ${found ? 'found' : 'missing'}">
            ${found ? '✅ Installed' : '❌ Not installed'}
          </div>
        </div>
      </div>
      <div class="engine-desc">${engine.description}</div>
      ${found && path ? `<div class="engine-formats" style="font-size:10.5px;color:var(--t3);font-family:monospace">${esc(path)}</div>` : ''}
      <div class="engine-formats">${engine.formats}</div>
      ${!found
        ? `<a class="engine-install-btn" data-url="${esc(engine.installUrl)}" href="#">Download &amp; Install →</a>`
        : ''
      }
    `;

    card.querySelector('.engine-install-btn')?.addEventListener('click', async (e) => {
      e.preventDefault();
      try { await invoke('open_url', { url: e.target.dataset.url }); }
      catch { /* best effort */ }
    });

    grid.appendChild(card);
  }
}

// ── Drag-and-Drop (Tauri events) ────────────────────────
async function setupDragDrop() {
  const dropZone = document.getElementById('drop-zone');

  // Visual feedback from HTML5 events (no real paths here in Tauri)
  dropZone.addEventListener('dragover',  (e) => { e.preventDefault(); dropZone.classList.add('drag-over'); });
  dropZone.addEventListener('dragleave', ()  => dropZone.classList.remove('drag-over'));
  dropZone.addEventListener('drop',      (e) => { e.preventDefault(); dropZone.classList.remove('drag-over'); });

  // Actual file paths come from Tauri's drag-drop event
  await listen('tauri://drag-drop', (event) => {
    dropZone.classList.remove('drag-over');
    const paths = event.payload?.paths || [];
    if (paths.length > 0) handleFilePaths(paths);
  });

  await listen('tauri://drag', () => {
    dropZone.classList.add('drag-over');
  });

  await listen('tauri://drag-cancelled', () => {
    dropZone.classList.remove('drag-over');
  });
}

// ── Output Folder ───────────────────────────────────────
async function pickOutputFolder() {
  try {
    const folder = await invoke('pick_output_folder');
    if (folder) {
      state.outputFolder = folder;
      updateOutputFolderUI();
    }
  } catch (err) {
    showToast(`Could not pick folder: ${err}`, 'error');
  }
}

function resetOutputFolder() {
  state.outputFolder = null;
  updateOutputFolderUI();
  showToast('Output folder reset to same as input', 'info');
}

function updateOutputFolderUI() {
  const displayText = state.outputFolder || 'Same folder as input';
  document.getElementById('output-folder-display').textContent   = displayText;
  document.getElementById('settings-output-path').textContent    = state.outputFolder || 'Same as input file';
}

// ── Wire Up Buttons ─────────────────────────────────────
document.getElementById('browse-btn').addEventListener('click', async () => {
  try {
    const paths = await invoke('pick_files');
    if (paths && paths.length > 0) handleFilePaths(paths);
  } catch (err) {
    showToast(`Could not open file picker: ${err}`, 'error');
  }
});

document.getElementById('add-more-btn').addEventListener('click', async () => {
  try {
    const paths = await invoke('pick_files');
    if (paths && paths.length > 0) handleFilePaths(paths);
  } catch (err) {
    showToast(`Could not open file picker: ${err}`, 'error');
  }
});

document.getElementById('clear-all-btn').addEventListener('click', () => {
  state.files = [];
  renderFileList();
});

document.getElementById('convert-all-btn').addEventListener('click', convertAll);

document.getElementById('cancel-all-btn').addEventListener('click', async () => {
  // Mark queued jobs first: they never reach the backend, so the registry
  // knows nothing about them.
  const stoppable = state.jobs.filter(
    j => j.status === 'pending' || ACTIVE_STATUSES.includes(j.status)
  );
  stoppable.forEach(j => { j.cancelRequested = true; updateJobUI(j); });

  try { await invoke('cancel_all_jobs'); }
  catch (err) { showToast(`Could not cancel: ${err}`, 'error'); }
});

document.getElementById('change-output-btn').addEventListener('click', pickOutputFolder);

document.getElementById('refresh-engines-btn').addEventListener('click', () => {
  loadEngineStatus();
  // Installing Tesseract changes the available languages too.
  loadOcrLanguages();
});

// Settings
document.getElementById('settings-change-output').addEventListener('click', pickOutputFolder);
document.getElementById('settings-reset-output').addEventListener('click', resetOutputFolder);

const qualitySlider  = document.getElementById('quality-slider');
const qualityDisplay = document.getElementById('quality-display');
qualitySlider.addEventListener('input', () => {
  state.defaultQuality = parseInt(qualitySlider.value, 10);
  qualityDisplay.textContent = state.defaultQuality;
  // Apply to queued files that still expose a quality control.
  state.files.forEach(f => {
    const hasQuality = getOptionSpecs(f.category, f.outputFormat, f.ext).some(s => s.key === 'quality');
    if (hasQuality) f.options = { ...f.options, quality: state.defaultQuality };
  });
  renderFileList();
});

// ── Progress events from Rust ───────────────────────────
async function setupProgressListener() {
  await listen('conversion-progress', (event) => {
    const { jobId, percent, status, detail } = event.payload;
    const job = state.jobs.find(j => j.id === jobId);
    if (job && ACTIVE_STATUSES.includes(job.status)) {
      job.percent = percent;
      job.status  = status || 'converting';
      job.detail  = detail || null;
      updateJobUI(job);
    }
  });
}

// ── OCR Languages ───────────────────────────────────────
async function loadOcrLanguages() {
  const select = document.getElementById('ocr-lang-select');
  const hint   = document.getElementById('ocr-lang-hint');

  let langs = [];
  try { langs = await invoke('get_ocr_languages'); }
  catch { langs = []; }

  // "osd" is orientation detection, not a readable language.
  state.ocrLanguages = (langs || []).filter(l => l !== 'osd');

  if (state.ocrLanguages.length === 0) {
    select.innerHTML = '<option value="eng">English</option>';
    select.disabled  = true;
    hint.textContent = 'Tesseract is not installed — see the Engines page.';
    return;
  }

  select.disabled  = false;
  select.innerHTML = state.ocrLanguages
    .map(code => `<option value="${esc(code)}">${esc(OCR_LANG_NAMES[code] || code)}</option>`)
    .join('');

  // Keep the current choice if it survived, otherwise fall back sensibly.
  if (!state.ocrLanguages.includes(state.ocrLang)) {
    state.ocrLang = state.ocrLanguages.includes('eng') ? 'eng' : state.ocrLanguages[0];
  }
  select.value = state.ocrLang;

  let folder = '';
  try { folder = await invoke('ocr_language_folder'); } catch { /* best effort */ }

  hint.textContent = state.ocrLanguages.length === 1
    ? `Only one language pack installed. Add more .traineddata files to ${folder || 'the app tessdata folder'}.`
    : `${state.ocrLanguages.length} language packs installed${folder ? ` — add more in ${folder}` : ''}.`;
}

document.getElementById('ocr-lang-select').addEventListener('change', (e) => {
  state.ocrLang = e.target.value;
  // Apply to files already queued that expose the same choice.
  state.files.forEach(f => {
    const hasOcr = getOptionSpecs(f.category, f.outputFormat, f.ext).some(s => s.key === 'ocrLang');
    if (hasOcr) f.options = { ...f.options, ocrLang: state.ocrLang };
  });
  renderFileList();
});

// ── Init ─────────────────────────────────────────────────
async function init() {
  await setupDragDrop();
  await setupProgressListener();

  // Check engines in background (badge update)
  try {
    const status = await invoke('get_engine_status');
    state.engineStatus = status;
    const missing = ENGINE_INFO.filter(e => !status[e.key]).length;
    if (missing > 0) {
      const badge = document.getElementById('engines-badge');
      badge.textContent   = missing;
      badge.style.display = 'inline-flex';
    }
  } catch {
    // silently ignore — engines page will show error when visited
  }

  updateOutputFolderUI();
  await loadOcrLanguages();
}

init().catch(console.error);