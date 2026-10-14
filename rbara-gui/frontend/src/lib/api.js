import { invoke } from '@tauri-apps/api/core'
import { open } from '@tauri-apps/plugin-dialog'

export async function pickPdfFiles() {
  const selected = await open({
    multiple: true,
    filters: [{ name: 'PDF', extensions: ['pdf'] }],
  })
  if (!selected) return []
  return Array.isArray(selected) ? selected : [selected]
}

export async function loadMetadata(path) {
  return await invoke('load_metadata', { path })
}

export async function trimMarks(paths, outputDir, overwrite) {
  return await invoke('trim_marks', { paths, outputDir, overwrite })
}

export async function resizeToBleed(paths, bleedInches, outputDir, overwrite) {
  return await invoke('resize_to_bleed', {
    paths,
    bleedInches,
    outputDir,
    overwrite,
  })
}

export async function exportImages(paths, format, dpi, quality, outputDir, cmyk = false, sourceProfile = null, destinationProfile = null, renderingIntent = 'RelativeColorimetric') {
  return await invoke('export_images', { paths, format, dpi, quality, outputDir, cmyk, sourceProfile, destinationProfile, renderingIntent })
}

export async function rotate(paths, degrees, outputDir, overwrite) {
  return await invoke('rotate', { paths, degrees, outputDir, overwrite })
}

export async function setMediaBox(
  paths,
  widthInches,
  heightInches,
  outputDir,
  overwrite,
) {
  return await invoke('set_media_box', {
    paths,
    widthInches,
    heightInches,
    outputDir,
    overwrite,
  })
}

export async function remapColors(
  paths,
  from,
  to,
  tolerance,
  outputDir,
  overwrite,
) {
  return await invoke('remap_colors', {
    paths,
    from,
    to,
    tolerance,
    outputDir,
    overwrite,
  })
}

export async function convertColorSpace(
  paths,
  fromProfile,
  toProfile,
  intent,
  outputDir,
  overwrite,
  blackPointCompensation = true,
) {
  return await invoke('convert_color_space', {
    paths,
    fromProfile,
    toProfile,
    intent,
    outputDir,
    overwrite,
    blackPointCompensation,
  })
}

export async function flattenSpots(
  paths,
  outputDir,
  overwrite,
  iccProfile = null,
) {
  return await invoke('flatten_spots', {
    paths,
    outputDir,
    overwrite,
    iccProfile,
  })
}

export async function outlineText(paths, outputDir, overwrite) {
  return await invoke('outline_text', { paths, outputDir, overwrite })
}

export async function addTrimBox(paths, bleedInches, outputDir, overwrite) {
  return await invoke('add_trim_box', {
    paths,
    bleedInches,
    outputDir,
    overwrite,
  })
}

export async function splitPages(paths, panelWidthPts, outputDir, overwrite) {
  return await invoke('split_pages', {
    paths,
    panelWidthPts,
    outputDir,
    overwrite,
  })
}

export async function stitchPages(paths, spreadWidthPts, outputDir, overwrite) {
  return await invoke('stitch_pages', {
    paths,
    spreadWidthPts,
    outputDir,
    overwrite,
  })
}

export async function extractPages(paths, pageNums, outputDir, overwrite) {
  return await invoke('extract_pages', {
    paths,
    pageNums,
    outputDir,
    overwrite,
  })
}

export async function listDirs(path) {
  return await invoke('list_dirs', { path })
}

export async function listPdfFiles(path) {
  return await invoke('list_pdf_files', { path })
}

export async function exitApp() {
  return await invoke('exit_app')
}

export async function minimizeWindow() {
  return await invoke('minimize_window')
}

export async function toggleMaximizeWindow() {
  return await invoke('toggle_maximize_window')
}

export async function pickOutputDir() {
  const selected = await open({ directory: true, multiple: false })
  return typeof selected === 'string' ? selected : null
}

// Returns file size in KB via a cheap fs::metadata call (no PDF parsing). Used
// to hard-gate oversized files on add before any heavy load.
export async function getFileSize(path) {
  return await invoke('get_file_size', { path })
}

export async function loadSettings() {
  return await invoke('load_settings')
}

export async function saveSettings(settings) {
  return await invoke('save_settings', { settings })
}

export async function loadIccProfile() {
  return await invoke('load_icc_profile')
}

export async function listCustomProfiles() {
  return await invoke('list_custom_profiles')
}

export async function openInViewer(path, page = 0, dpi = 150) {
  return await invoke('open_in_viewer', { path, page, dpi })
}

// Notify a running rbv process of a new file path. No-ops silently if rbv is
// not open — safe to fire-and-forget without awaiting.
export async function notifyViewer(path) {
  return await invoke('notify_viewer', { path })
}

// Read the rbara: XMP block from a PDF processed by rustybara.
// Returns null for unprocessed files or files that can't be opened.
export async function readXmpMetadata(path) {
  return await invoke('read_xmp_metadata', { path })
}

// Parses a 1-indexed page string like "1, 3-5, 7" into 0-indexed numbers for the backend.
export function parsePageNums(input) {
  return [
    ...new Set(
      String(input)
        .split(',')
        .flatMap((s) => {
          s = s.trim()
          const range = s.match(/^(\d+)-(\d+)$/)
          if (range) {
            const from = parseInt(range[1], 10)
            const to = parseInt(range[2], 10)
            return Array.from(
              { length: Math.max(0, to - from + 1) },
              (_, i) => from + i,
            )
          }
          const n = parseInt(s, 10)
          return isNaN(n) ? [] : [n]
        })
        .filter((n) => n >= 1)
        .map((n) => n - 1),
    ),
  ].sort((a, b) => a - b)
}

export function basename(path) {
  if (!path) return ''
  const i = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'))
  return i >= 0 ? path.slice(i + 1) : path
}

export function colorSpaceTagClass(cs) {
  if (cs === 'PureCMYK') return 'cmyk'
  if (cs === 'PureRGB') return 'rgb'
  if (cs === 'Mixed') return 'mixed'
  return ''
}

export function formatSize(kb) {
  if (kb < 1024) return `${kb} KB`
  if (kb < 1024 * 1024) return `${(kb / 1024).toFixed(1)} MB`
  if (kb < 1024 * 1024 * 1024) return `${(kb / (1024 * 1024)).toFixed(2)} GB`
  return `${(kb / (1024 * 1024 * 1024)).toFixed(2)} TB`
}

export function colorSpaceLabel(cs) {
  switch (cs) {
    case 'PureCMYK':
      return 'CMYK'
    case 'PureRGB':
      return 'RGB'
    case 'Mixed':
      return 'Mixed'
    default:
      return '—'
  }
}
