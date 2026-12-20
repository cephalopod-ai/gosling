import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { createRequire } from 'node:module';
import { test } from 'node:test';

// Use the desktop test environment without executing any fetched resources.
const { JSDOM } = createRequire(new URL('../../../ui/desktop/package.json', import.meta.url))(
  'jsdom',
);
const readTemplate = (file) =>
  readFileSync(new URL('../src/autovisualiser/templates/' + file, import.meta.url), 'utf8');

function setup(t, name) {
  const html = readTemplate(name + '_template.html').replace(/{{[A-Z_]+}}/g, '');
  const { window } = new JSDOM(html, { runScripts: 'outside-only' });
  t.after(() => window.close());
  let onData;
  window.McpAppBridge = {
    init(options) {
      onData = options.onData;
    },
    reportSize() {},
    showError(message) {
      assert.fail(message);
    },
  };
  const scripts = window.document.scripts;
  window.eval(scripts[scripts.length - 1].textContent);
  return { window, onData };
}

test('map uses text for marker fields and only copies safe popup formatting', (t) => {
  const { window, onData } = setup(t, 'map');
  window.eval(readTemplate('assets/leaflet.min.js'));
  const markers = [];
  const marker = window.L.marker;
  window.L.marker = (...args) => {
    const result = marker(...args);
    markers.push(result);
    return result;
  };

  const markup = '<img src="x" onerror="bad()">';
  onData({
    clustering: false,
    autoFit: false,
    markers: [
      { lat: 1, lng: 2, name: markup, description: markup, color: 'red;">' + markup, value: 42 },
      {
        lat: 3,
        lng: 4,
        color: 'red',
        popup: '<p style="color:red"><b onclick="bad()">Safe</b>' + markup + '</p>',
      },
    ],
  });

  const popup = markers[0].getPopup().getContent();
  assert.equal(popup.querySelector('h3').textContent, markup);
  assert.equal(popup.lastChild.textContent, markup);
  assert.match(popup.textContent, /Value: 42/);
  assert.equal(popup.querySelector('img'), null);
  const custom = markers[1].getPopup().getContent();
  assert.equal(custom.innerHTML, '<p><b>Safe</b></p>');
  const icons = window.document.querySelectorAll('.custom-marker');
  assert.equal(icons[0].querySelector('img'), null);
  assert.equal(icons[1].firstChild.style.backgroundColor, 'red');
});

test('Mermaid error messages cannot insert HTML', async (t) => {
  const { window, onData } = setup(t, 'mermaid');
  const message = '<svg onload="bad()"></svg>';
  window.mermaid = {
    initialize(options) {
      assert.equal(options.securityLevel, 'strict');
    },
    async render() {
      throw new Error(message);
    },
  };
  onData('invalid diagram');
  await new Promise((resolve) => setImmediate(resolve));
  const error = window.document.querySelector('.mermaid-error');
  assert.equal(error.textContent, message);
  assert.equal(error.childElementCount, 0);
});
