// Run: node scripts/test-full-content.mjs
import assert from 'node:assert/strict';
import { createServer } from 'vite';
import react from '@vitejs/plugin-react';
import { chromium } from 'playwright';
import { fileURLToPath } from 'node:url';

const root = fileURLToPath(new URL('..', import.meta.url));
const fixture = `
import React, { useState } from 'react';
import AppHeader from '/src/features/app/components/AppHeader';
import { useClipboardItemRenderer } from '/src/shared/hooks/useClipboardItemRenderer';
import { useKeyboardNavigation } from '/src/shared/hooks/useKeyboardNavigation';
import { VirtualClipboardList } from '/src/features/clipboard/components/VirtualClipboardList';
import { translations } from '/src/locales';
const noop = () => {};
const token = 'sk-synthetic-test-value-only-END';
const longText = Array.from({length: 18}, (_, i) => '第' + (i + 1) + '行：完整内容显示测试').join('\\n');
const url = 'https://example.invalid/' + 'long-path-segment/'.repeat(25) + 'URL-END';
const entries = [
  {id: 1, content_type: 'text', content: token, preview: token, tags: ['sensitive', 'apikey']},
  {id: 2, content_type: 'text', content: longText, preview: '第1行：预览已截断…', tags: []},
  {id: 3, content_type: 'url', content: url, preview: 'https://example.invalid/…', tags: ['sensitive']},
  {id: 4, content_type: 'rich_text', content: longText, preview: '富文本预览', html_content: '<b>富文本预览</b>', tags: []},
  {id: 5, content_type: 'file', content: 'C:/synthetic/' + '很长的文件名称'.repeat(20) + '.txt', preview: '', tags: []}
].map(item => ({timestamp: Date.now(), source_app: 'Synthetic.exe', is_pinned: false, ...item}));
export default function Fixture() {
  const [showFullContent, setShowFullContent] = useState(false);
  const [revealedIds, setRevealedIds] = useState(new Set());
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [isKeyboardMode, setIsKeyboardMode] = useState(false);
  const copyToClipboard = async () => {window.copyCalls++};
  useKeyboardNavigation({filteredHistory: entries, selectedIndex, setSelectedIndex,
    isKeyboardMode, setIsKeyboardMode, showSettings: false, showTagManager: false,
    chatMode: false, editingTagsId: null, arrowKeySelection: true, richPasteHotkey: '',
    searchInputRef: {current: null}, copyToClipboard, setSearch: noop});
  const compactMode = new URLSearchParams(location.search).has('compact');
  const t = key => translations.zh[key] || key;
  const {renderItemContent} = useClipboardItemRenderer({
    privacyProtection: true, showFullContent, revealedIds, setRevealedIds,
    isKeyboardMode, selectedIndex, isWindowPinned: false,
    editingTagsId: null, tagInput: '', allTags: [], tagColors: {}, theme: 'mica', language: 'zh', t,
    showSourceAppIcon: false, compactMode, richTextSnapshotPreview: false,
    sensitiveMaskPrefixVisible: 3, sensitiveMaskSuffixVisible: 3, sensitiveMaskEmailDomain: false,
    quickPasteHintsById: {}, dragOutEnabled: false, onStartDragOut: noop,
    processingAiId: null, aiEnabled: false, aiOptionsOpenId: null, setAiOptionsOpenId: noop,
    copyToClipboard, setSelectedIndex,
    openContent: noop, togglePin: noop, deleteEntry: noop,
    setEditingTagsId: noop, setTagInput: noop, handleUpdateTags: noop, handleAIAction: noop
  });
  return <div className="app-container"><div className="app-workspace">
    <AppHeader t={t} showFullContent={showFullContent} setShowFullContent={setShowFullContent}
      showSettings={false} showTagManager={false} showEmojiPanel={false}
      tagManagerEnabled={false} emojiPanelEnabled={false} dragOutEnabled={false}
      fileServerEnabled={false} isWindowPinned={false} showSearchBox={false}
      clearHistory={noop} setDragOutEnabled={noop} setShowSettings={noop} search="" />
    <div style={{height: 1200}}><VirtualClipboardList key={String(showFullContent)}
      items={entries} renderItem={renderItemContent} compactMode={compactMode}
      selectedIndex={-1} isKeyboardMode={false} hasMore={false} isLoading={false} /></div>
  </div></div>;
}`;

const server = await createServer({
  configFile: false, root, logLevel: 'error',
  optimizeDeps: { noDiscovery: true, include: ['react', 'react-dom/client', 'react/jsx-dev-runtime'] },
  plugins: [{
    name: 'full-content-fixture', enforce: 'pre',
    load(id) { if (id.replaceAll('\\', '/').endsWith('/src/App.tsx')) return fixture; }
  }, react()],
  server: { host: '127.0.0.1', port: 0, watch: { ignored: ['**/src-tauri/**'] } }
});
let browser;
try {
  await server.listen();
  const origin = `http://127.0.0.1:${server.httpServer.address().port}`;
  browser = await chromium.launch({ channel: 'chrome', headless: true });
  const page = await browser.newPage({ viewport: { width: 800, height: 1400 } });
  const errors = [];
  page.on('pageerror', error => errors.push(error.message));
  await page.addInitScript(() => {
    window.copyCalls = 0;
    window.__TAURI_INTERNALS__ = {
      invoke: command => Promise.resolve(command === 'plugin:window|is_visible' ? true : null),
      transformCallback: () => 1,
      convertFileSrc: path => path,
      metadata: { currentWindow: { label: 'main' }, currentWebview: { label: 'main' } }
    };
    window.__TAURI_EVENT_PLUGIN_INTERNALS__ = { unregisterListener() {} };
    document.addEventListener('DOMContentLoaded', () => {
      document.documentElement.classList.add('theme-mica', 'dark-mode');
      document.body.classList.add('theme-mica', 'dark-mode');
    });
  });
  await page.route('**/*', route => new URL(route.request().url()).origin === origin
    ? route.continue() : route.abort());

  for (const compact of [false, true]) {
    for (const width of [800, 375]) {
      await page.setViewportSize({ width, height: 1400 });
      await page.goto(origin + (compact ? '/?compact' : '/'));
      const toggle = page.getByRole('button', { name: '显示完整内容（含敏感内容）', exact: true });
      await toggle.waitFor();
      const tokenPreview = page.locator('#clipboard-item-1 .content-preview');
      assert.ok(!(await tokenPreview.textContent()).includes('sk-synthetic-test-value-only-END'));
      assert.equal(await toggle.getAttribute('aria-pressed'), 'false');
      await toggle.click();
      const restore = page.getByRole('button', { name: '恢复默认预览', exact: true });
      assert.equal(await restore.getAttribute('aria-pressed'), 'true');
      assert.equal(await tokenPreview.textContent(), 'sk-synthetic-test-value-only-END');
      for (const id of [2, 4]) {
        const preview = page.locator('#clipboard-item-' + id + ' .content-preview');
        assert.ok((await preview.textContent()).includes('第18行：完整内容显示测试'));
        const dimensions = await preview.evaluate(node => ({
          height: node.clientHeight, scrollHeight: node.scrollHeight,
          width: node.clientWidth, scrollWidth: node.scrollWidth,
          clamp: getComputedStyle(node).webkitLineClamp
        }));
        assert.ok(dimensions.height > 150, 'All eighteen lines must occupy height');
        assert.ok(dimensions.scrollHeight <= dimensions.height + 1, 'No vertical clipping');
        assert.ok(dimensions.scrollWidth <= dimensions.width + 1, 'No horizontal clipping');
        assert.equal(dimensions.clamp, 'none');
      }
      assert.ok((await page.locator('#clipboard-item-3 .content-preview').textContent()).endsWith('URL-END'));
      assert.equal(await page.locator('.item-tags-container.overlay').count(), 0);
      assert.equal(await page.evaluate(() => window.copyCalls), 0, 'Toolbar must not trigger paste');
      if (!compact && width === 800) await page.screenshot({ path: 'artifacts/full-content/expanded.png', fullPage: true });
      await page.locator('body').focus();
      await page.keyboard.press('ArrowDown');
      await page.locator('.history-item.selected').waitFor();
      await restore.focus();
      await page.keyboard.press('Enter');
      await toggle.waitFor();
      assert.equal(await page.evaluate(() => window.copyCalls), 0, 'Focused toolbar button must own Enter in navigation mode');
      assert.ok(!(await tokenPreview.textContent()).includes('sk-synthetic-test-value-only-END'));
      assert.equal(await page.locator('#clipboard-item-2 .content-preview').textContent(), '第1行：预览已截断…');
      await toggle.click();
      await page.reload();
      await toggle.waitFor();
      assert.equal(await toggle.getAttribute('aria-pressed'), 'false', 'Full display must not persist on restart');
      console.log(`PASS: ${compact ? 'compact' : 'normal'} ${width}px — reveal, full text, wrapping, restore, keyboard, reload`);
    }
  }
  assert.deepEqual(errors, []);
} finally {
  await browser?.close();
  await server.close();
}
