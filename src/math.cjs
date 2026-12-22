// Convert only TeX math, using local fonts and no HTML or file-loading packages.
const {mathjax} = require('mathjax-full/js/mathjax.js');
const {TeX} = require('mathjax-full/js/input/tex.js');
const {SVG} = require('mathjax-full/js/output/svg.js');
const {liteAdaptor} = require('mathjax-full/js/adaptors/liteAdaptor.js');
const {RegisterHTMLHandler} = require('mathjax-full/js/handlers/html.js');
require('mathjax-full/js/input/tex/ams/AmsConfiguration.js');
const adapter = liteAdaptor();
RegisterHTMLHandler(adapter);
const doc = mathjax.document('', {
  InputJax: new TeX({packages: ['base', 'ams'], maxBuffer: 8192}),
  OutputJax: new SVG({fontCache: 'none'})
});
const node = adapter.firstChild(doc.convert(require('fs').readFileSync(0, 'utf8')));
if (adapter.outerHTML(node).includes('data-mjx-error')) {
  throw Error('Invalid TeX expression');
}
const [, , width, height] = adapter.getAttribute(node, 'viewBox').split(/\s+/);
adapter.setAttribute(node, 'width', width);
adapter.setAttribute(node, 'height', height);
process.stdout.write(adapter.outerHTML(node).replaceAll('currentColor', '#142f43'));
