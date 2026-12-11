<script lang="ts">
  // Rubylight's mark: the same white "R" on a rounded ruby square as the app
  // icon (rust/assets/make-icon.ps1) and the favicon, so the console, the tray
  // and setup all show one mark. Decorative: the name always sits beside it.
  let { size = 32 }: { size?: number } = $props();
</script>

<!-- ClueLight: ClueLight's mark, its app icon (docs/readme/icons/app.svg in DanielD2G/ClueHost) at 32 units: a window
     glyph on a navy square with a faint outline, in the tokens cluelight-theme.css sets. -->
<svg class="brand-mark" width={size} height={size} viewBox="0 0 32 32" aria-hidden="true" focusable="false">
  <rect x="0.5" y="0.5" width="31" height="31" rx="8" fill="var(--brand)" stroke="var(--brand-ink)" stroke-opacity="0.45" />
  <g fill="none" stroke="var(--brand-ink)" stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round">
    <rect x="6.25" y="8" width="19.5" height="16" rx="2.25" />
    <path d="M6.25 12h19.5M11.5 12v12" />
  </g>
</svg>

<style>
  .brand-mark {
    flex: none;
    display: block;
  }
</style>
