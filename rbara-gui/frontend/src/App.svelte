<script>
  import { onMount } from 'svelte'
  import { provideAppState } from './lib/context.js'
  import * as api from './lib/api.js'
  import { sizeExceedsLimit } from './lib/resource.js'
  import { quips as builtinQuips, randomQuip } from './lib/quips.js'
  import { RESERVED_KEYS } from './lib/shortcuts.js'
  import { applyTheme } from './lib/themes.js'
  import Titlebar from './components/Titlebar.svelte'
  import Toolbar from './components/Toolbar.svelte'
  import FileStrip from './components/FileStrip.svelte'
  import ActionSidebar from './components/ActionSidebar.svelte'
  import ActionTabBar from './components/ActionTabBar.svelte'
  import ActionBar from './components/ActionBar.svelte'
  import MetaGrid from './components/MetaGrid.svelte'
  import MetaAccordion from './components/MetaAccordion.svelte'
  import PreviewStrip from './components/PreviewStrip.svelte'
  import ParamsPanel from './components/ParamsPanel.svelte'
  import LogPane from './components/LogPane.svelte'
  import LogDrawer from './components/LogDrawer.svelte'
  import LogStrip from './components/LogStrip.svelte'
  import StatusBar from './components/StatusBar.svelte'
  import HelpOverlay from './components/HelpOverlay.svelte'
  import CmdBar from './components/CmdBar.svelte'
  import ResourceWarningModal from './components/ResourceWarningModal.svelte'
  import ForNotice from './components/ForNotice.svelte'

  // ---------- core state ----------
  let files = $state([]) // [{path, name, colorSpace, sizeKb}]
  let activeFile = $state(null) // index | null
  let metadata = $state(null)
  let activeAction = $state('trim') // 'trim' | 'resize' | 'export' | 'remap' | 'output' | 'settings'
  let processing = $state(false)
  let overwrite = $state(false)
  let outputDir = $state(null)
  let actionLog = $state([]) // {ok, message, output_paths, timestamp, action}
  let helpVisible = $state(false)
  // theme_preset bootstraps from localStorage so the first render is correct
  // before settings load. Falls back to ember-dark which matches :root defaults.
  let theme = $state(
    localStorage.getItem('rbara-theme') === 'light'
      ? 'ember-light'
      : 'ember-dark',
  )
  let cmdBarVisible = $state(false)
  let cmdBarInput = $state('')
  let chordPending = $state(null)
  let chordTimer = null
  let dragOver = $state(false)
  let quip = $state(randomQuip())
  let largeFileBlock = $state(null) // { name, sizeKb } | null — file refused as too large
  let forNotice = $state(null) // { message: string } | null
  let hasProcessedInOverwrite = false // session flag, not reactive

  // ---------- settings ----------
  let settings = $state(null)

  // Keep theme_preset in sync with settings once loaded.
  $effect(() => {
    if (settings?.theme_preset) theme = settings.theme_preset
  })

  // Apply CSS variables and body class whenever theme or fonts change.
  $effect(() => {
    applyTheme(theme, settings?.font_sans, settings?.font_mono)
  })

  // Hydrate per-action defaults from settings on first load and after reset.
  $effect(() => {
    if (!settings?.defaults) return
    const d = settings.defaults
    params.bleedInches = d.bleed_inches
    params.exportFormat = d.export_format
    params.exportDpi = d.export_dpi
    params.remapTolerance = d.remap_tolerance
    params.trimBoxBleedInches = d.trim_box_bleed_inches
    params.splitPanelInches = d.split_panel_inches
    params.stitchSpreadInches = d.stitch_spread_inches
    params.convertIntent = d.color_intent
  })

  // ---- Rebindable action shortcut map ----------------------------------------
  // Maps a single key to an activeAction id. Navigation keys, chord sequences,
  // and direct-command keys (o, f, v, a, n, i, ?, Enter, Escape) are not here —
  // they remain hardcoded and are not user-rebindable in v1.
  const DEFAULT_SHORTCUTS = {
    t: 'trim',
    r: 'resize',
    R: 'rotate',
    x: 'export',
    m: 'remap',
    c: 'colorspace',
    s: 'spots',
    b: 'addtrimbox',
    M: 'setmediabox',
    T: 'outlinetext',
    p: 'splitpages',
    g: 'stitchpages',
    e: 'extractpages',
    '/': 'output',
    ',': 'settings',
  }
  // settings.shortcuts stores {action_id → key} (SettingsPanel format).
  // DEFAULT_SHORTCUTS stores {key → action_id} (dispatch format).
  // Build the final dispatch map by converting user overrides and removing
  // the superseded default key so old and new key never both trigger the action.
  // Reserved direct-command keys are skipped so a stale/hand-edited
  // settings.json can never shadow the hardcoded commands.
  let shortcuts = $derived.by(() => {
    const result = { ...DEFAULT_SHORTCUTS }
    for (const [actionId, newKey] of Object.entries(
      settings?.shortcuts ?? {},
    )) {
      if (!newKey || RESERVED_KEYS.includes(newKey)) continue
      for (const k of Object.keys(result)) {
        if (result[k] === actionId) {
          delete result[k]
          break
        }
      }
      result[newKey] = actionId
    }
    return result
  })

  // Reverse map: action_id → key — used by HelpOverlay and Ctrl+key handlers.
  let actionToKey = $derived(
    Object.fromEntries(Object.entries(shortcuts).map(([k, v]) => [v, k])),
  )

  let fileXmp = $state(null) // rbara XMP block for the active file, or null

  // Map action IDs to XMP op name prefixes for guard + panel highlighting
  const ACTION_TO_OP = {
    trim: 'trim',
    resize: 'resize',
    rotate: 'rotate',
    addtrimbox: 'add_trim_box',
    setmediabox: 'set_media_box',
    remap: 'remap_color',
    colorspace: 'convert_color_space',
    spots: 'flatten_spots',
    outlinetext: 'outline_text',
    splitpages: 'split_pages',
    stitchpages: 'stitch_pages',
    extractpages: 'extract_pages',
  }

  // Reactively re-fetch XMP whenever the active file's path changes.
  $effect(() => {
    const path = activeFile !== null ? files[activeFile]?.path : null
    // Skip XMP read for placeholder files (metadata === null means the file was
    // too large to load metadata — opening it with pdfium here would block the
    // IPC thread before the user even responds to the resource warning modal).
    if (!path || files[activeFile]?.metadata === null) {
      fileXmp = null
      return
    }
    let cancelled = false
    api
      .readXmpMetadata(path)
      .then((xmp) => {
        if (!cancelled) fileXmp = xmp
      })
      .catch(() => {
        if (!cancelled) fileXmp = null
      })
    return () => {
      cancelled = true
    }
  })

  let customProfiles = $state([]) // [{name, description, color_space}]

  let params = $state({
    bleedInches: 0.125,
    exportFormat: 'jpg',
    exportDpi: 150,
    exportQuality: 90,
    exportCmyk: false,
    rotateDegrees: 90,
    remapFrom: [1.0, 1.0, 1.0, 1.0],
    remapTo: [0.6, 0.4, 0.2, 1.0],
    remapTolerance: 1.0,
    fromProfile: 'AdobeRGB1998',
    toProfile: 'USWebCoatedSWOP',
    convertIntent: 'RelativeColorimetric',
    convertBlackPointCompensation: true,
    spotIccProfile: null,
    trimBoxBleedInches: 0.125,
    setMediaBoxWidthInches: 8.5,
    setMediaBoxHeightInches: 11,
    extractPagesInput: '1',
    splitPanelInches: 5.83,
    stitchSpreadInches: 8.5,
  })

  // ---------- layout state ----------
  let windowWidth = $state(window.innerWidth)
  let windowHeight = $state(window.innerHeight)
  let layout = $derived(
    settings?.layout_override ??
      (windowWidth > (settings?.wide_breakpoint_px ?? 900)
        ? 'wide'
        : windowHeight > windowWidth
          ? 'vertical'
          : 'square'),
  )

  // ---------- preflight ----------
  let canTrim = $derived(metadata?.has_trimbox ?? false)
  let canResize = $derived(metadata?.has_trimbox ?? false)
  let isMixedCs = $derived(metadata?.color_space === 'Mixed')
  let isPureRgb = $derived(metadata?.color_space === 'PureRGB')

  // ---------- output hint ----------
  let activeFileObj = $derived(
    activeFile !== null && files[activeFile] ? files[activeFile] : null,
  )
  let scopedFiles = $derived(files.filter((f) => f.scoped))
  let scopedPaths = $derived(scopedFiles.map((f) => f.path))
  let scopedCount = $derived(scopedFiles.length)
  let outputHint = $derived.by(() => {
    if (!activeFileObj) return ''
    const stem = activeFileObj.name.replace(/\.pdf$/i, '')
    const dir = outputDir ? outputDir.replace(/[\\/]+$/, '') + '/' : ''
    if (activeAction === 'splitpages') return `→ ${dir}${stem}_split.pdf`
    if (activeAction === 'stitchpages') return `→ ${dir}${stem}_stitch.pdf`
    if (overwrite) return activeFileObj.name
    const ext = activeAction === 'export' ? params.exportFormat : 'pdf'
    const suffix = activeAction === 'export' ? '_processed_1' : '_processed'
    return `→ ${dir}${stem}${suffix}.${ext}`
  })

  // ---------- file loading ----------
  async function addFilesFromPaths(paths) {
    for (const path of paths) {
      if (files.some((f) => f.path === path)) continue

      const name = api.basename(path)

      // ── Hard size gate — no PDF parsing (instant fs::metadata) ──────────────
      // Very large PDFs can't be parsed without freezing the app, so oversized
      // files are refused outright rather than added. A failed/unknown size
      // fails safe: sizeExceedsLimit(null) returns true → treated as too large.
      let sizeKb = null
      try {
        sizeKb = await api.getFileSize(path)
      } catch (_) {
        // Intentionally swallowed — handled as "too large" below.
      }
      if (sizeExceedsLimit(sizeKb, settings?.resource_warn_size_mb ?? 200)) {
        largeFileBlock = { name, sizeKb: sizeKb ?? 0 }
        continue // do not add the file
      }

      // ── Within limits — load metadata (async; never blocks the UI) ──────────
      try {
        const meta = await api.loadMetadata(path)
        const fileObj = {
          path,
          name,
          colorSpace: meta.color_space,
          sizeKb: meta.file_size_kb,
          metadata: meta,
          scoped: true,
        }
        files = [...files, fileObj]
        maybeShowFor('add', [fileObj.name])
      } catch (e) {
        actionLog = [
          {
            ok: false,
            message: typeof e === 'string' ? e : String(e),
            output_paths: [],
            timestamp: new Date().toLocaleTimeString(),
            action: 'LoadMetadata',
          },
          ...actionLog,
        ]
      }
    }
    if (activeFile === null && files.length > 0) {
      selectFile(0)
    }
  }

  function dismissLargeFile() {
    largeFileBlock = null
  }

  async function addFiles() {
    let paths
    try {
      paths = await api.pickPdfFiles()
    } catch (e) {
      console.error(e)
      return
    }
    if (!paths.length) return
    await addFilesFromPaths(paths)
  }

  // Launch a file in rbv, but first warn for oversized files. rbv opens the PDF
  // synchronously on its own main thread (PdfPipeline::open), so a large file
  // freezes the viewer for many seconds while lopdf parses it.
  function viewInRbv(fileObj) {
    if (!fileObj) return
    // Files are size-gated on add, so this only triggers when the block is
    // disabled/raised and a large file got in anyway — rbv opens the PDF
    // synchronously on its own main thread, freezing the viewer while it parses.
    if (
      sizeExceedsLimit(fileObj.sizeKb, settings?.resource_warn_size_mb ?? 200)
    ) {
      const ok = window.confirm(
        `"${fileObj.name}" is large (${api.formatSize(fileObj.sizeKb ?? 0)}).\n\n` +
          `Opening it in rbv loads the entire document and can freeze the viewer ` +
          `for many seconds. Open it anyway?`,
      )
      if (!ok) return
    }
    api.openInViewer(fileObj.path).catch(console.error)
  }

  function removeFile(idx) {
    files = files.filter((_, i) => i !== idx)
    if (files.length === 0) {
      activeFile = null
      metadata = null
    } else if (activeFile === idx) {
      selectFile(0)
    } else if (activeFile !== null && activeFile > idx) {
      activeFile -= 1
    }
  }

  function selectFile(idx) {
    activeFile = idx
    metadata = files[idx]?.metadata ?? null
  }

  function clearAll() {
    files = []
    activeFile = null
    metadata = null
  }

  function openCmdBar(initial = '') {
    cmdBarInput = initial
    cmdBarVisible = true
  }

  function closeCmdBar() {
    cmdBarVisible = false
    cmdBarInput = ''
  }

  function refreshQuip() {
    if (settings?.quips_enabled === false) return
    const pool = settings?.custom_quips?.length
      ? settings.custom_quips
      : builtinQuips
    quip = pool[Math.floor(Math.random() * pool.length)]
  }

  async function saveSettings(newSettings) {
    await api.saveSettings(newSettings)
    settings = newSettings
    // Keep theme in sync immediately so the body class updates without waiting
    // for the $effect cycle.
    if (newSettings.theme) theme = newSettings.theme
  }

  async function executeCmdBar(parsed) {
    if (parsed.cmd === 'ba') {
      clearAll()
    } else if (parsed.cmd === 'minimize') {
      closeCmdBar()
      api.minimizeWindow().catch(console.error)
      return
    } else if (parsed.cmd === 'maximize') {
      closeCmdBar()
      api.toggleMaximizeWindow().catch(console.error)
      return
    } else if (parsed.cmd === 'nq') {
      refreshQuip()
    } else if (parsed.cmd === 'exit') {
      closeCmdBar()
      api.exitApp().catch(() => window.close())
      return
    } else if (parsed.cmd === 'theme') {
      theme = theme === 'dark' ? 'light' : 'dark'
    } else if (parsed.cmd === 'settings') {
      activeAction = 'settings'
    } else if (parsed.cmd === '/n') {
      closeCmdBar()
      try {
        const dir = await api.pickOutputDir()
        if (dir) outputDir = dir
      } catch (e) {
        console.error(e)
      }
      return
    } else if (parsed.cmd === '/s') {
      outputDir = null
    } else if (parsed.cmd === 'sa') {
      scopeAll()
    } else if (parsed.cmd === 'sd') {
      if (parsed.indices) {
        const set = new Set(parsed.indices)
        files = files.map((f, i) => ({
          ...f,
          scoped: set.has(i) ? false : f.scoped,
        }))
      } else {
        scopeNone()
      }
    } else if (parsed.cmd === 's') {
      if (parsed.indices) {
        const set = new Set(parsed.indices)
        files = files.map((f, i) => ({
          ...f,
          scoped: set.has(i) ? true : f.scoped,
        }))
      } else if (parsed.index != null) {
        files = files.map((f, i) => ({ ...f, scoped: i === parsed.index }))
      } else {
        const base = activeFile ?? 0
        files = files.map((f, i) => ({
          ...f,
          scoped: i === base || i === base + 1,
        }))
      }
    } else if (parsed.cmd === 'v') {
      const targets =
        parsed.index != null
          ? [files[parsed.index]].filter(Boolean)
          : files.filter((f) => f.scoped)
      targets.forEach((f) => viewInRbv(f))
    } else if (parsed.cmd === 'csrc') {
      params.fromProfile = parsed.profile
      activeAction = 'colorspace'
    } else if (parsed.cmd === 'cdst') {
      params.toProfile = parsed.profile
      activeAction = 'colorspace'
    } else if (parsed.cmd === '/n-dir') {
      closeCmdBar()
      outputDir = parsed.path
      return
    } else if (parsed.cmd === 'f-file') {
      closeCmdBar()
      addFilesFromPaths([parsed.path])
      return
    } else if (parsed.cmd === 'bd') {
      const sorted = [...parsed.indices].sort((a, b) => b - a)
      for (const idx of sorted) removeFile(idx)
    } else if (parsed.cmd === ':b') {
      params.trimBoxBleedInches = parsed.isDefault ? 0.125 : parsed.value
      activeAction = 'addtrimbox'
    } else if (parsed.cmd === ':r') {
      params.bleedInches = parsed.isDefault ? 0.125 : parsed.value
      activeAction = 'resize'
    } else if (parsed.cmd === ':e') {
      params.extractPagesInput = parsed.isDefault ? '1' : parsed.value
      activeAction = 'extractpages'
    } else if (parsed.cmd === ':x') {
      if (parsed.fmtDefault || parsed.fmt !== null) {
        params.exportFormat = parsed.fmtDefault ? 'jpg' : parsed.fmt
      }
      if (parsed.dpiDefault || parsed.dpi !== null) {
        params.exportDpi = parsed.dpiDefault ? 150 : parsed.dpi
      }
      activeAction = 'export'
    } else if (parsed.cmd === ':p') {
      params.splitPanelInches = parsed.isDefault ? 5.83 : parsed.inches
      activeAction = 'splitpages'
    } else if (parsed.cmd === ':g') {
      params.stitchSpreadInches = parsed.isDefault ? 8.5 : parsed.inches
      activeAction = 'stitchpages'
    } else if (parsed.cmd === ':sp') {
      params.spotIccProfile = parsed.isDefault ? null : parsed.profile
      activeAction = 'spots'
    } else if (parsed.cmd === ':m') {
      if (parsed.target === 'src') {
        params.remapFrom = parsed.isDefault
          ? [1.0, 1.0, 1.0, 1.0]
          : parsed.modifier === 'p'
            ? parsed.values.map((v) => v / 100)
            : parsed.values
        activeAction = 'remap'
      } else if (parsed.target === 'dst') {
        params.remapTo = parsed.isDefault
          ? [0.6, 0.4, 0.2, 1.0]
          : parsed.modifier === 'p'
            ? parsed.values.map((v) => v / 100)
            : parsed.values
        activeAction = 'remap'
      } else if (parsed.target === 'tol') {
        params.remapTolerance = parsed.isDefault
          ? 1.0
          : parsed.modifier === 'p'
            ? parsed.values / 100
            : parsed.values
        activeAction = 'remap'
      }
    }
    closeCmdBar()
  }

  // Raise the Friendly Overwrite Reminder if conditions are met.
  // Trigger 1 (scope shift): only after at least one overwrite action has run.
  // Trigger 2 (new file): fires regardless of prior processing history.
  function maybeShowFor(trigger, names) {
    if (!overwrite) return
    if (settings?.for_enabled === false) return
    if (forNotice) return // already visible
    if (trigger === 'scope' && !hasProcessedInOverwrite) return
    const label =
      names.length === 1
        ? `"${names[0]}" will be modified in place if you run now.`
        : `${names.length} files are scoped and will be modified in place if you run now.`
    forNotice = { message: `Overwrite is on — ${label}` }
  }

  function toggleScope(idx) {
    const wasScoped = files[idx]?.scoped
    files = files.map((f, i) => (i === idx ? { ...f, scoped: !f.scoped } : f))
    if (!wasScoped) maybeShowFor('scope', [files[idx]?.name].filter(Boolean))
  }
  function scopeIn(idx) {
    files = files.map((f, i) => (i === idx ? { ...f, scoped: true } : f))
    maybeShowFor('scope', [files[idx]?.name].filter(Boolean))
  }
  function scopeOut(idx) {
    files = files.map((f, i) => (i === idx ? { ...f, scoped: false } : f))
  }
  function scopeAll() {
    files = files.map((f) => ({ ...f, scoped: true }))
    maybeShowFor(
      'scope',
      files.map((f) => f.name),
    )
  }
  function scopeNone() {
    files = files.map((f) => ({ ...f, scoped: false }))
  }
  function invertScope() {
    files = files.map((f) => ({ ...f, scoped: !f.scoped }))
    const nowScoped = files.filter((f) => f.scoped).map((f) => f.name)
    if (nowScoped.length > 0) maybeShowFor('scope', nowScoped)
  }

  // ---------- vim-style file navigation ----------
  function navigateVisual(idx, dir) {
    const chips = Array.from(document.querySelectorAll('.file-chip'))
    if (!chips[idx] || chips.length === 0) return idx
    const rects = chips.map((el) => el.getBoundingClientRect())
    const curTop = Math.round(rects[idx].top)
    const centerX = rects[idx].left + rects[idx].width / 2
    const tops = rects.map((r) => Math.round(r.top))
    if (dir === 'j') {
      const nextTop = tops
        .filter((t) => t > curTop)
        .reduce((min, t) => Math.min(min, t), Infinity)
      if (nextTop === Infinity) return idx
      return tops.reduce((best, t, i) => {
        if (t !== nextTop) return best
        const dist = Math.abs(rects[i].left + rects[i].width / 2 - centerX)
        if (best === -1) return i
        return dist <
          Math.abs(rects[best].left + rects[best].width / 2 - centerX)
          ? i
          : best
      }, -1)
    } else {
      const prevTop = tops
        .filter((t) => t < curTop)
        .reduce((max, t) => Math.max(max, t), -Infinity)
      if (prevTop === -Infinity) return idx
      return tops.reduce((best, t, i) => {
        if (t !== prevTop) return best
        const dist = Math.abs(rects[i].left + rects[i].width / 2 - centerX)
        if (best === -1) return i
        return dist <
          Math.abs(rects[best].left + rects[best].width / 2 - centerX)
          ? i
          : best
      }, -1)
    }
  }

  function navigateFile(dir, scopeAction = 'none') {
    if (files.length === 0 || activeFile === null) return
    if (scopeAction === 'in') scopeIn(activeFile)
    else if (scopeAction === 'out') scopeOut(activeFile)
    let newIdx
    if (dir === 'h') newIdx = Math.max(0, activeFile - 1)
    else if (dir === 'l') newIdx = Math.min(files.length - 1, activeFile + 1)
    else newIdx = navigateVisual(activeFile, dir)
    selectFile(newIdx)
    document
      .querySelectorAll('.file-chip')
      [newIdx]?.scrollIntoView({ block: 'nearest', inline: 'nearest' })
  }

  // ---------- sidebar category expand state ----------
  const TRIM_IDS = new Set(['trim', 'addtrimbox'])
  const BOXES_IDS = new Set(['resize', 'setmediabox'])
  const MISC_IDS = new Set(['rotate', 'outlinetext'])
  const PAGES_IDS = new Set(['splitpages', 'stitchpages', 'extractpages'])
  const COLOR_IDS = new Set(['remap', 'colorspace', 'spots'])

  let trimExpanded = $state(TRIM_IDS.has(activeAction))
  let boxesExpanded = $state(BOXES_IDS.has(activeAction))
  let miscExpanded = $state(MISC_IDS.has(activeAction))
  let pagesExpanded = $state(PAGES_IDS.has(activeAction))
  let colorExpanded = $state(COLOR_IDS.has(activeAction))

  $effect(() => {
    if (TRIM_IDS.has(activeAction)) trimExpanded = true
    if (BOXES_IDS.has(activeAction)) boxesExpanded = true
    if (MISC_IDS.has(activeAction)) miscExpanded = true
    if (PAGES_IDS.has(activeAction)) pagesExpanded = true
    if (COLOR_IDS.has(activeAction)) colorExpanded = true
  })

  // ---------- run actions ----------
  async function replaceProcessedFiles(outputPaths) {
    const scopedIndices = files
      .map((f, i) => (f.scoped ? i : -1))
      .filter((i) => i !== -1)
    const updated = [...files]
    for (let j = 0; j < scopedIndices.length && j < outputPaths.length; j++) {
      const idx = scopedIndices[j]
      const newPath = outputPaths[j]
      try {
        const meta = await api.loadMetadata(newPath)
        updated[idx] = {
          path: newPath,
          name: api.basename(newPath),
          colorSpace: meta.color_space,
          sizeKb: meta.file_size_kb,
          metadata: meta,
          scoped: true,
        }
      } catch {
        // keep original entry if the output file can't be read
      }
    }
    files = updated
    if (activeFile !== null) {
      metadata = files[activeFile]?.metadata ?? null
    }
  }

  // Run an action against a list of paths, returning a consolidated ActionResult.
  async function runActionOnPaths(paths) {
    switch (activeAction) {
      case 'trim':
        return api.trimMarks(paths, outputDir, overwrite)
      case 'resize':
        return api.resizeToBleed(
          paths,
          params.bleedInches,
          outputDir,
          overwrite,
        )
      case 'rotate':
        return api.rotate(paths, params.rotateDegrees, outputDir, overwrite)
      case 'export':
        return api.exportImages(
          paths,
          params.exportFormat,
          params.exportDpi,
          Math.min(
            100,
            Math.max(1, Math.round(Number(params.exportQuality) || 90)),
          ),
          outputDir,
          params.exportCmyk,
          params.fromProfile,
          params.toProfile,
          params.convertIntent,
        )
      case 'addtrimbox':
        return api.addTrimBox(
          paths,
          params.trimBoxBleedInches,
          outputDir,
          overwrite,
        )
      case 'setmediabox':
        return api.setMediaBox(
          paths,
          params.setMediaBoxWidthInches,
          params.setMediaBoxHeightInches,
          outputDir,
          overwrite,
        )
      case 'outlinetext':
        return api.outlineText(paths, outputDir, overwrite)
      case 'splitpages':
        return api.splitPages(
          paths,
          params.splitPanelInches * 72,
          outputDir,
          overwrite,
        )
      case 'stitchpages':
        return api.stitchPages(
          paths,
          params.stitchSpreadInches * 72,
          outputDir,
          overwrite,
        )
      case 'extractpages':
        return api.extractPages(
          paths,
          api.parsePageNums(params.extractPagesInput),
          outputDir,
          overwrite,
        )
      case 'remap':
        return api.remapColors(
          paths,
          params.remapFrom,
          params.remapTo,
          params.remapTolerance,
          outputDir,
          overwrite,
        )
      case 'colorspace':
        return api.convertColorSpace(
          paths,
          params.fromProfile,
          params.toProfile,
          params.convertIntent,
          outputDir,
          overwrite,
          params.convertBlackPointCompensation,
        )
      case 'spots':
        return api.flattenSpots(
          paths,
          outputDir,
          overwrite,
          params.spotIccProfile,
        )
      default:
        return null
    }
  }

  async function runAction() {
    if (processing || files.length === 0) return
    if (activeAction === 'output' || activeAction === 'settings') return

    const scopedFiles = files.filter((f) => f.scoped)
    if (scopedFiles.length === 0) return

    const paths = scopedFiles.map((f) => f.path)

    // Double-processing guard: warn if the active file already has this op applied.
    const opName = ACTION_TO_OP[activeAction]
    if (
      opName &&
      fileXmp?.ops?.some((op) => op === opName || op.startsWith(opName + '('))
    ) {
      const label = opName.replace(/_/g, ' ')
      if (
        !window.confirm(
          `"${label}" has already been applied to this file. Run again?`,
        )
      ) {
        return
      }
    }

    processing = true
    forNotice = null // dismiss any pending FOR when the user commits to running

    const ACTION_LABELS = {
      trim: 'TrimMarks',
      resize: 'ResizeToBleed',
      export: 'ExportImages',
      remap: 'RemapColors',
      colorspace: 'ConvertColorSpace',
      spots: 'FlattenSpots',
      addtrimbox: 'AddTrimBox',
      splitpages: 'SplitPages',
      stitchpages: 'StitchPages',
      extractpages: 'ExtractPages',
      outlinetext: 'OutlineText',
      rotate: 'Rotate',
      setmediabox: 'SetMediaBox',
    }
    const SWAP_ACTIONS = new Set([
      'trim',
      'resize',
      'rotate',
      'remap',
      'colorspace',
      'spots',
      'addtrimbox',
      'setmediabox',
      'outlinetext',
      'extractpages',
      'splitpages',
      'stitchpages',
    ])
    const actionLabel = ACTION_LABELS[activeAction]
    if (!actionLabel) {
      processing = false
      return
    }

    try {
      const result = await runActionOnPaths(paths)
      if (result) {
        if (overwrite) hasProcessedInOverwrite = true
        actionLog = [{ ...result, action: actionLabel }, ...actionLog]
        if (SWAP_ACTIONS.has(activeAction) && result.output_paths.length > 0) {
          const activeWasScoped =
            activeFile !== null && files[activeFile]?.scoped
          await replaceProcessedFiles(result.output_paths)
          if (activeWasScoped && activeFile !== null) {
            const updatedPath = files[activeFile]?.path
            if (updatedPath) api.notifyViewer(updatedPath).catch(() => {})
          }
        }
      }
    } catch (e) {
      actionLog = [
        {
          ok: false,
          message: typeof e === 'string' ? e : String(e),
          output_paths: [],
          timestamp: new Date().toLocaleTimeString(),
          action: activeAction,
        },
        ...actionLog,
      ]
    } finally {
      processing = false
    }
  }

  // ---------- keyboard shortcuts ----------
  function handleKey(e) {
    // While the help modal is open it owns the keyboard (vim-style traversal
    // lives in HelpOverlay); the global shortcuts stay dormant until it closes.
    if (helpVisible) return
    const tag = document.activeElement?.tagName
    if (tag === 'INPUT' || tag === 'TEXTAREA' || tag === 'SELECT') return
    if (cmdBarVisible) return

    // Alt/Option+B chord initiation (buffer ops: →D = :bd, →A = :ba).
    // Match on e.code so Mac Option+B — which yields e.key '∫' — is caught too.
    if (e.altKey && !e.ctrlKey && !e.metaKey && e.code === 'KeyB') {
      clearTimeout(chordTimer)
      chordPending = 'b'
      chordTimer = setTimeout(() => {
        chordPending = null
      }, 2000)
      e.preventDefault()
      return
    }

    // Ctrl/Cmd+B — toggle the Boxes category expand.
    if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === 'b') {
      clearTimeout(chordTimer)
      chordTimer = null
      chordPending = null
      boxesExpanded = !boxesExpanded
      e.preventDefault()
      return
    }

    // Ctrl/Cmd+Q — refresh quip directly
    if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === 'q') {
      refreshQuip()
      e.preventDefault()
      return
    }

    // Ctrl/Cmd+/ chord: output path
    if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key === '/') {
      clearTimeout(chordTimer)
      chordPending = '/'
      chordTimer = setTimeout(() => {
        chordPending = null
      }, 2000)
      e.preventDefault()
      return
    }

    // Ctrl/Cmd+S chord: scope (fires scope current+next after 800ms if no follow-up)
    if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === 's') {
      clearTimeout(chordTimer)
      chordPending = 's'
      chordTimer = setTimeout(() => {
        chordPending = null
        if (files.length === 0) return
        const base = activeFile ?? 0
        files = files.map((f, i) => ({
          ...f,
          scoped: i === base || i === base + 1,
        }))
      }, 800)
      e.preventDefault()
      return
    }

    // Ctrl/Cmd+V: open viewer cmdbar for scoped files
    if ((e.ctrlKey || e.metaKey) && !e.altKey && e.key.toLowerCase() === 'v') {
      openCmdBar('v')
      e.preventDefault()
      return
    }

    // Chord completion: d → delete buffer, a → delete all
    if (chordPending === 'b') {
      clearTimeout(chordTimer)
      chordTimer = null
      chordPending = null
      const k = e.key.toLowerCase()
      if (k === 'd') {
        openCmdBar('bd')
        e.preventDefault()
        return
      }
      if (k === 'a') {
        openCmdBar('ba')
        e.preventDefault()
        return
      }
    }

    // Chord completion for /: n → pick custom dir, s → same as source
    if (chordPending === '/') {
      clearTimeout(chordTimer)
      chordTimer = null
      chordPending = null
      const k = e.key.toLowerCase()
      if (k === 'n') {
        api
          .pickOutputDir()
          .then((dir) => {
            if (dir) outputDir = dir
          })
          .catch(console.error)
        e.preventDefault()
        return
      }
      if (k === 's') {
        outputDir = null
        e.preventDefault()
        return
      }
    }

    // Chord completion for s: a → scope all, d → scope none, digit → scope file N
    if (chordPending === 's') {
      clearTimeout(chordTimer)
      chordTimer = null
      chordPending = null
      if (files.length > 0) {
        const k = e.key.toLowerCase()
        if (k === 'a') {
          scopeAll()
          e.preventDefault()
          return
        }
        if (k === 'd') {
          scopeNone()
          e.preventDefault()
          return
        }
        if (/^\d$/.test(e.key)) {
          const idx = parseInt(e.key, 10) - 1
          if (idx >= 0)
            files = files.map((f, i) => ({ ...f, scoped: i === idx }))
          e.preventDefault()
          return
        }
        const base = activeFile ?? 0
        files = files.map((f, i) => ({
          ...f,
          scoped: i === base || i === base + 1,
        }))
      }
    }

    // Ctrl/Cmd+h/l/j/k: scope out current file, then navigate
    // Ctrl/Cmd+i: toggle active file scope
    // Ctrl/Cmd+t/p/c: toggle sidebar category expand
    if ((e.ctrlKey || e.metaKey) && !e.altKey) {
      const k = e.key.toLowerCase()
      const navDir = {
        h: 'h',
        l: 'l',
        j: 'j',
        k: 'k',
        arrowleft: 'h',
        arrowright: 'l',
        arrowdown: 'j',
        arrowup: 'k',
      }[k]
      if (navDir && files.length > 0) {
        clearTimeout(chordTimer)
        chordTimer = null
        chordPending = null
        navigateFile(navDir, 'out')
        e.preventDefault()
        return
      }
      if (k === 'i' && activeFile !== null) {
        toggleScope(activeFile)
        e.preventDefault()
        return
      }
      {
        const trimKey = (actionToKey['trim'] ?? 't').toLowerCase()
        const pagesKey = (actionToKey['splitpages'] ?? 'p').toLowerCase()
        const colorKey = (actionToKey['colorspace'] ?? 'c').toLowerCase()
        if (k === trimKey || k === pagesKey || k === colorKey) {
          clearTimeout(chordTimer)
          chordTimer = null
          chordPending = null
          if (k === trimKey) trimExpanded = !trimExpanded
          else if (k === pagesKey) pagesExpanded = !pagesExpanded
          else colorExpanded = !colorExpanded
          e.preventDefault()
          return
        }
      }
    }

    if (e.ctrlKey || e.metaKey || e.altKey) return

    // Rebindable action shortcuts — resolved through the user shortcut map.
    if (shortcuts[e.key] !== undefined) {
      activeAction = shortcuts[e.key]
      e.preventDefault()
      return
    }

    switch (e.key) {
      case 'h':
        navigateFile('h')
        break
      case 'l':
        navigateFile('l')
        break
      case 'j':
        navigateFile('j')
        break
      case 'k':
        navigateFile('k')
        break
      case 'ArrowLeft':
        navigateFile('h', e.shiftKey ? 'in' : 'none')
        break
      case 'ArrowRight':
        navigateFile('l', e.shiftKey ? 'in' : 'none')
        break
      case 'ArrowDown':
        navigateFile('j', e.shiftKey ? 'in' : 'none')
        break
      case 'ArrowUp':
        navigateFile('k', e.shiftKey ? 'in' : 'none')
        break
      case 'H':
        navigateFile('h', 'in')
        break
      case 'L':
        navigateFile('l', 'in')
        break
      case 'J':
        navigateFile('j', 'in')
        break
      case 'K':
        navigateFile('k', 'in')
        break
      case ':':
        openCmdBar('')
        break
      case 'o':
        overwrite = !overwrite
        if (!overwrite) {
          hasProcessedInOverwrite = false
          forNotice = null
        }
        break
      case 'f':
        addFiles()
        break
      case 'v':
        viewInRbv(activeFileObj)
        break
      case 'a':
        scopeAll()
        break
      case 'n':
        scopeNone()
        break
      case 'i':
        invertScope()
        break
      case '?':
        helpVisible = !helpVisible
        break
      case 'Escape':
        if (helpVisible) helpVisible = false
        break
      case 'Enter':
        if (files.length > 0 && !processing) runAction()
        break
      default:
        return
    }
    e.preventDefault()
  }

  onMount(() => {
    const onResize = () => {
      windowWidth = window.innerWidth
      windowHeight = window.innerHeight
    }
    window.addEventListener('resize', onResize)
    document.addEventListener('keydown', handleKey)

    api
      .loadSettings()
      .then((s) => {
        settings = s
      })
      .catch(() => {})

    api
      .listCustomProfiles()
      .then((saved) => {
        customProfiles = saved
      })
      .catch(() => {})

    let unlistenDrop = null
    import('@tauri-apps/api/webviewWindow')
      .then(({ getCurrentWebviewWindow }) =>
        getCurrentWebviewWindow().onDragDropEvent((event) => {
          if (event.payload.type === 'hover') {
            dragOver = true
          } else if (event.payload.type === 'drop') {
            dragOver = false
            const pdfPaths = event.payload.paths.filter((p) =>
              p.toLowerCase().endsWith('.pdf'),
            )
            if (pdfPaths.length > 0) addFilesFromPaths(pdfPaths)
          } else {
            dragOver = false
          }
        }),
      )
      .then((fn) => {
        unlistenDrop = fn
      })
      .catch(() => {})

    return () => {
      window.removeEventListener('resize', onResize)
      document.removeEventListener('keydown', handleKey)
      if (unlistenDrop) unlistenDrop()
    }
  })

  // ---------- expose to children ----------
  provideAppState({
    get files() {
      return files
    },
    get activeFile() {
      return activeFile
    },
    get activeFileObj() {
      return activeFileObj
    },
    get metadata() {
      return metadata
    },
    get activeAction() {
      return activeAction
    },
    set activeAction(v) {
      activeAction = v
    },
    get processing() {
      return processing
    },
    get overwrite() {
      return overwrite
    },
    set overwrite(v) {
      overwrite = v
      if (!v) {
        hasProcessedInOverwrite = false
        forNotice = null
      }
    },
    get outputDir() {
      return outputDir
    },
    set outputDir(v) {
      outputDir = v
    },
    get actionLog() {
      return actionLog
    },
    get params() {
      return params
    },
    get customProfiles() {
      return customProfiles
    },
    addCustomProfile(p) {
      customProfiles = [...customProfiles, p]
    },
    logAction(entry) {
      actionLog = [entry, ...actionLog]
    },
    get layout() {
      return layout
    },
    get canTrim() {
      return canTrim
    },
    get canResize() {
      return canResize
    },
    get isMixedCs() {
      return isMixedCs
    },
    get isPureRgb() {
      return isPureRgb
    },
    get outputHint() {
      return outputHint
    },
    get helpVisible() {
      return helpVisible
    },
    set helpVisible(v) {
      helpVisible = v
    },
    get theme() {
      return theme
    },
    set theme(v) {
      theme = v
    },
    get settings() {
      return settings
    },
    saveSettings,
    get shortcuts() {
      return shortcuts
    },
    get actionToKey() {
      return actionToKey
    },
    get cmdBarVisible() {
      return cmdBarVisible
    },
    get cmdBarInput() {
      return cmdBarInput
    },
    set cmdBarInput(v) {
      cmdBarInput = v
    },
    openCmdBar,
    closeCmdBar,
    executeCmdBar,
    get quip() {
      return quip
    },
    refreshQuip,
    get scopedFiles() {
      return scopedFiles
    },
    get scopedPaths() {
      return scopedPaths
    },
    get scopedCount() {
      return scopedCount
    },
    addFiles,
    viewInRbv,
    removeFile,
    selectFile,
    clearAll,
    runAction,
    toggleScope,
    scopeIn,
    scopeOut,
    scopeAll,
    scopeNone,
    invertScope,
    get fileXmp() {
      return fileXmp
    },
    get actionToOp() {
      return ACTION_TO_OP
    },
    get trimExpanded() {
      return trimExpanded
    },
    set trimExpanded(v) {
      trimExpanded = v
    },
    get boxesExpanded() {
      return boxesExpanded
    },
    set boxesExpanded(v) {
      boxesExpanded = v
    },
    get miscExpanded() {
      return miscExpanded
    },
    set miscExpanded(v) {
      miscExpanded = v
    },
    get pagesExpanded() {
      return pagesExpanded
    },
    set pagesExpanded(v) {
      pagesExpanded = v
    },
    get colorExpanded() {
      return colorExpanded
    },
    set colorExpanded(v) {
      colorExpanded = v
    },
  })
</script>

<Titlebar />

{#if largeFileBlock}
  <ResourceWarningModal file={largeFileBlock} onDismiss={dismissLargeFile} />
{/if}

{#if forNotice}
  <ForNotice
    message={forNotice.message}
    onTurnOff={() => {
      overwrite = false
      hasProcessedInOverwrite = false
      forNotice = null
    }}
    onKeep={() => {
      forNotice = null
    }}
  />
{/if}

{#if layout === 'wide'}
  <Toolbar />
  <FileStrip />
  <div class="app-body">
    <ActionSidebar />
    <div class="center-pane">
      <PreviewStrip />
      <MetaGrid />
      <ParamsPanel />
    </div>
    <LogPane />
  </div>
{:else if layout === 'square'}
  <FileStrip />
  <ActionTabBar />
  <div class="center-pane fill">
    <MetaGrid compact />
    <ParamsPanel />
    <LogStrip />
  </div>
{:else}
  <FileStrip />
  <ActionBar />
  <div class="center-pane fill">
    <MetaAccordion />
    <ParamsPanel />
  </div>
  <LogDrawer />
{/if}

<StatusBar />

{#if dragOver}
  <div class="drag-overlay" aria-hidden="true">
    <div class="drag-box">Drop PDFs</div>
  </div>
{/if}

{#if helpVisible}
  <HelpOverlay />
{/if}

<CmdBar />

<style>
  .app-body {
    display: flex;
    flex: 1;
    overflow: hidden;
  }
  .center-pane {
    flex: 1;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    background: var(--bg);
    min-width: 0;
  }
  .center-pane.fill {
    flex: 1;
  }
  .drag-overlay {
    position: fixed;
    inset: 0;
    background: rgba(232, 104, 7, 0.1);
    border: 2px dashed var(--orange);
    pointer-events: none;
    z-index: 900;
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .drag-box {
    background: var(--panel);
    border: 1px solid var(--orange);
    border-radius: 6px;
    padding: 10px 20px;
    font-size: 13px;
    color: var(--orange);
    font-family: var(--sans);
  }
</style>
