#!/usr/bin/env node
/**
 * TypeScript AST -> GPUI Layout Skeleton & Structural Spec Generator.
 *
 * Uses the repository's local `node_modules/typescript` compiler API (no regex JSX parsing)
 * to parse official `fluxer_app/src/**\/*.tsx` files and emit either:
 *   - `--format rust` (default): composable GPUI layout skeleton with exact `css::<mod>::apply_*`,
 *     `.flx(...)`, primitive mappings, conditional branches, and slot comments.
 *   - `--format json`: deterministic AST summary (imports, CSS classes used, JSX tree, data-flx tags,
 *     headings/text, child components) for `dev.py audit` parity checks.
 */

import {readFileSync, existsSync} from 'node:fs';
import {dirname, relative, resolve, posix} from 'node:path';
import {createRequire} from 'node:module';

const require = createRequire(import.meta.url);
const REPO = resolve(dirname(new URL(import.meta.url).pathname.replace(/^\/([A-Za-z]:)/, '$1')), '../..');
const APP_SRC = resolve(REPO, 'fluxer_app/src');
const ts = require(resolve(REPO, 'node_modules/typescript'));

const PRIMITIVE_MAP = {
  Button: 'primitives::button',
  FormSwitch: 'primitives::form_switch',
  Switch: 'primitives::form_switch',
  Checkbox: 'primitives::checkbox',
  RadioGroup: 'primitives::radio_group',
  RadioItem: 'primitives::radio_group_item',
  Slider: 'primitives::slider',
  FormCombobox: 'primitives::form_combobox',
  Modal: 'primitives::modal',
  Tabs: 'primitives::tabs',
  Tooltip: 'primitives::tooltip',
  ContextMenu: 'primitives::context_menu',
  LiveBadge: 'primitives::live_badge',
  MentionBadge: 'primitives::mention_badge',
};

function toSnakeCase(name) {
  return name
    .replace(/([a-z0-9])([A-Z])/g, '$1_$2')
    .replace(/[^a-zA-Z0-9]+/g, '_')
    .replace(/^_+|_+$/g, '')
    .toLowerCase();
}

function resolveImportRel(spec, filePath) {
  if (spec.startsWith('@app/')) {
    return spec.slice('@app/'.length);
  }
  if (spec.startsWith('.')) {
    const abs = resolve(dirname(filePath), spec);
    const rel = relative(APP_SRC, abs).split('\\').join('/');
    return rel;
  }
  return spec;
}

function loadCssModulesMap() {
  const cgPath = resolve(REPO, 'tools/client/codegen_css.py');
  const src = readFileSync(cgPath, 'utf8');
  const map = new Map();
  const blockMatch = src.match(/MODULES:\s*dict\[str,\s*str\]\s*=\s*\{([\s\S]*?)\n\}/);
  if (blockMatch) {
    for (const m of blockMatch[1].matchAll(/"([^"]+)":\s*"([^"]+)"/g)) {
      map.set(m[2], m[1]);
    }
  }
  return map;
}

function loadGeneratedStyleFns() {
  const genPath = resolve(REPO, 'fluxer_client/theme/src/css_generated.rs');
  const byMod = new Map();
  if (!existsSync(genPath)) return byMod;
  const src = readFileSync(genPath, 'utf8');
  let curMod = null;
  for (const line of src.split(/\r?\n/)) {
    const mm = line.match(/^pub mod (\w+)\s*\{/);
    if (mm) {
      curMod = mm[1];
      if (!byMod.has(curMod)) byMod.set(curMod, new Set());
      continue;
    }
    if (line.startsWith('}')) {
      curMod = null;
      continue;
    }
    if (curMod) {
      const fm = line.match(/^\s*pub fn (apply_\w+)/);
      if (fm) byMod.get(curMod).add(fm[1]);
    }
  }
  return byMod;
}

function extractCssRefs(expr, cssAliases, out) {
  if (!expr) return;
  if (ts.isPropertyAccessExpression(expr) && ts.isIdentifier(expr.expression)) {
    const alias = expr.expression.text;
    if (cssAliases.has(alias)) {
      out.push({alias, mod: cssAliases.get(alias), className: expr.name.text});
      return;
    }
  }
  if (ts.isElementAccessExpression(expr) && ts.isIdentifier(expr.expression) && ts.isStringLiteral(expr.argumentExpression)) {
    const alias = expr.expression.text;
    if (cssAliases.has(alias)) {
      out.push({alias, mod: cssAliases.get(alias), className: expr.argumentExpression.text});
      return;
    }
  }
  ts.forEachChild(expr, (ch) => extractCssRefs(ch, cssAliases, out));
}

function shortExpr(node, sf) {
  const txt = node.getText(sf).replace(/\s+/g, ' ').trim();
  return txt.length > 52 ? txt.slice(0, 49) + '...' : txt;
}

function parseTsx(filePath, cssModulesMap, genFnsByMod) {
  const sourceText = readFileSync(filePath, 'utf8');
  const sf = ts.createSourceFile(filePath, sourceText, ts.ScriptTarget.Latest, true, ts.ScriptKind.TSX);

  const cssAliases = new Map(); // alias -> {rel, modName}
  const cssModules = [];
  const childComponents = [];
  const uiPrimitives = [];
  const icons = [];

  for (const stmt of sf.statements) {
    if (!ts.isImportDeclaration(stmt) || !stmt.importClause) continue;
    const spec = stmt.moduleSpecifier.text;
    const rel = resolveImportRel(spec, filePath);
    if (spec.endsWith('.css')) {
      const modName = cssModulesMap.get(rel) || null;
      const alias = stmt.importClause.name ? stmt.importClause.name.text : 'styles';
      const entry = {alias, rel, modName};
      cssAliases.set(alias, entry);
      cssModules.push(entry);
    } else if (spec.includes('@phosphor-icons')) {
      if (stmt.importClause.namedBindings && ts.isNamedImports(stmt.importClause.namedBindings)) {
        for (const el of stmt.importClause.namedBindings.elements) {
          icons.push(el.name.text);
        }
      }
    } else if (stmt.importClause.namedBindings && ts.isNamedImports(stmt.importClause.namedBindings)) {
      const names = stmt.importClause.namedBindings.elements.map((e) => e.name.text).filter((n) => /^[A-Z]/.test(n));
      if (names.length === 0) continue;
      if (rel.includes('features/ui/') || rel.includes('components/dialogs/Modal')) {
        for (const n of names) uiPrimitives.push({name: n, rel, rust: PRIMITIVE_MAP[n] || null});
      } else if (!/\/(state|hooks|utils|constants|commands|engine|models)\//.test('/' + rel)) {
        for (const n of names) {
          if (!/(Props|State|Type|Config|Descriptor|Context|Handle|Tab|Error)$/.test(n)) {
            childComponents.push({name: n, rel});
          }
        }
      }
    }
  }

  // Track local `const foo = (<JSX...>)` bindings so we can inline or annotate slots clearly.
  const allCssRefs = [];
  const allFlxTags = [];
  const allTexts = [];

  function walkJsx(node, depth = 0) {
    if (!node || depth > 24) return null;
    if (ts.isParenthesizedExpression(node)) return walkJsx(node.expression, depth);

    if (ts.isJsxText(node)) {
      const t = node.text.replace(/\s+/g, ' ').trim();
      if (!t) return null;
      allTexts.push(t);
      return {kind: 'text', text: t};
    }

    if (ts.isJsxExpression(node)) {
      if (!node.expression) return null;
      const e = node.expression;
      if (ts.isBinaryExpression(e) && e.operatorToken.kind === ts.SyntaxKind.AmpersandAmpersandToken) {
        const inner = walkJsx(e.right, depth + 1);
        if (!inner) return null;
        return {kind: 'if', cond: shortExpr(e.left, sf), child: inner};
      }
      if (ts.isConditionalExpression(e)) {
        const tBranch = walkJsx(e.whenTrue, depth + 1);
        const fBranch = walkJsx(e.whenFalse, depth + 1);
        if (!tBranch && !fBranch) return null;
        return {kind: 'ternary', cond: shortExpr(e.condition, sf), whenTrue: tBranch, whenFalse: fBranch};
      }
      if (ts.isCallExpression(e) && ts.isPropertyAccessExpression(e.expression) && e.expression.name.text === 'map') {
        const fn = e.arguments[0];
        let bodyNode = null;
        if (fn && (ts.isArrowFunction(fn) || ts.isFunctionExpression(fn))) {
          if (ts.isBlock(fn.body)) {
            const ret = findFirstReturnJsx(fn.body);
            bodyNode = ret ? walkJsx(ret, depth + 1) : null;
          } else {
            bodyNode = walkJsx(fn.body, depth + 1);
          }
        }
        return {kind: 'map', target: shortExpr(e.expression.expression, sf), child: bodyNode};
      }
      if (ts.isIdentifier(e)) {
        return {kind: 'slot', name: e.text};
      }
      if (ts.isStringLiteral(e)) {
        allTexts.push(e.text);
        return {kind: 'text', text: e.text};
      }
      if (ts.isJsxElement(e) || ts.isJsxSelfClosingElement(e) || ts.isJsxFragment(e)) {
        return walkJsx(e, depth + 1);
      }
      return null;
    }

    if (ts.isJsxFragment(node)) {
      const children = node.children.map((c) => walkJsx(c, depth + 1)).filter(Boolean);
      return {kind: 'fragment', children};
    }

    if (ts.isJsxElement(node) || ts.isJsxSelfClosingElement(node)) {
      const opening = ts.isJsxElement(node) ? node.openingElement : node;
      const tag = opening.tagName.getText(sf);
      const cssRefs = [];
      let flx = null;
      const props = {};

      for (const attr of opening.attributes.properties) {
        if (!ts.isJsxAttribute(attr)) continue;
        const propName = attr.name.getText(sf);
        const init = attr.initializer;
        if (propName === 'data-flx' && init && ts.isStringLiteral(init)) {
          flx = init.text;
          allFlxTags.push(flx);
        } else if (propName.toLowerCase().includes('classname') && init) {
          if (ts.isJsxExpression(init) && init.expression) {
            extractCssRefs(init.expression, cssAliases, cssRefs);
          }
        } else if (['title', 'label', 'description', 'variant', 'size', 'heading', 'placeholder', 'small', 'fitContainer'].includes(propName)) {
          if (!init) props[propName] = true;
          else if (ts.isStringLiteral(init)) props[propName] = init.text;
          else if (ts.isJsxExpression(init) && init.expression) props[propName] = shortExpr(init.expression, sf);
        }
      }

      for (const r of cssRefs) allCssRefs.push(r);

      const children = ts.isJsxElement(node)
        ? node.children.map((c) => walkJsx(c, depth + 1)).filter(Boolean)
        : [];

      // Collapse <Trans>text</Trans> into plain text node
      if (tag === 'Trans' && children.length > 0 && children.every((c) => c.kind === 'text')) {
        const joined = children.map((c) => c.text).join(' ');
        return {kind: 'text', text: joined};
      }

      return {kind: 'element', tag, flx, cssRefs, props, children};
    }
    return null;
  }

  function findFirstReturnJsx(block) {
    let found = null;
    function visit(n) {
      if (found) return;
      if (ts.isReturnStatement(n) && n.expression) {
        const expr = ts.isParenthesizedExpression(n.expression) ? n.expression.expression : n.expression;
        if (ts.isJsxElement(expr) || ts.isJsxSelfClosingElement(expr) || ts.isJsxFragment(expr)) {
          found = expr;
          return;
        }
      }
      if (!ts.isFunctionLike(n)) ts.forEachChild(n, visit);
    }
    ts.forEachChild(block, visit);
    return found;
  }

  // Extract all named JSX variable bindings + primary component returns
  const trees = [];
  function collectComponentTrees(node) {
    if (ts.isVariableDeclaration(node) && ts.isIdentifier(node.name) && node.initializer) {
      const init = ts.isParenthesizedExpression(node.initializer) ? node.initializer.expression : node.initializer;
      if (ts.isJsxElement(init) || ts.isJsxSelfClosingElement(init) || ts.isJsxFragment(init)) {
        const tree = walkJsx(init, 0);
        if (tree) trees.push({name: node.name.text, role: 'binding', tree});
        return;
      }
    }
    if (ts.isReturnStatement(node) && node.expression) {
      const expr = ts.isParenthesizedExpression(node.expression) ? node.expression.expression : node.expression;
      if (ts.isJsxElement(expr) || ts.isJsxSelfClosingElement(expr) || ts.isJsxFragment(expr)) {
        const tree = walkJsx(expr, 0);
        if (tree) trees.push({name: 'return', role: 'return', tree});
        return;
      }
    }
    ts.forEachChild(node, collectComponentTrees);
  }
  collectComponentTrees(sf);

  // Deduplicate CSS class usage and check against css_generated.rs
  const cssUsageMap = new Map();
  for (const r of allCssRefs) {
    const fnName = 'apply_' + toSnakeCase(r.className);
    const key = `${r.mod.rel}::${r.className}`;
    if (!cssUsageMap.has(key)) {
      const modName = r.mod.modName;
      const inCodegen = modName !== null;
      const fnExists = modName !== null && genFnsByMod.has(modName) && genFnsByMod.get(modName).has(fnName);
      cssUsageMap.set(key, {
        cssFile: r.mod.rel,
        rustMod: modName,
        className: r.className,
        rustFn: modName ? `css::${modName}::${fnName}` : null,
        inCodegen,
        fnExists,
      });
    }
  }

  return {
    file: relative(REPO, filePath).split('\\').join('/'),
    cssModules,
    cssUsage: [...cssUsageMap.values()],
    uiPrimitives,
    childComponents,
    icons: [...new Set(icons)],
    flxTags: [...new Set(allFlxTags)],
    trees,
  };
}

function emitRustNode(node, indent, genFnsByMod, lines) {
  const pad = ' '.repeat(indent);
  if (!node) return;
  if (node.kind === 'text') {
    lines.push(`${pad}.child(${JSON.stringify(node.text)})`);
    return;
  }
  if (node.kind === 'slot') {
    lines.push(`${pad}// SLOT: {${node.name}}`);
    return;
  }
  if (node.kind === 'if') {
    lines.push(`${pad}// IF (${node.cond}):`);
    emitRustNode(node.child, indent + 4, genFnsByMod, lines);
    return;
  }
  if (node.kind === 'ternary') {
    lines.push(`${pad}// IF (${node.cond}):`);
    if (node.whenTrue) emitRustNode(node.whenTrue, indent + 4, genFnsByMod, lines);
    if (node.whenFalse) {
      lines.push(`${pad}// ELSE:`);
      emitRustNode(node.whenFalse, indent + 4, genFnsByMod, lines);
    }
    return;
  }
  if (node.kind === 'map') {
    lines.push(`${pad}// MAP (${node.target}):`);
    if (node.child) emitRustNode(node.child, indent + 4, genFnsByMod, lines);
    return;
  }
  if (node.kind === 'fragment') {
    for (const ch of node.children) emitRustNode(ch, indent, genFnsByMod, lines);
    return;
  }
  if (node.kind === 'element') {
    const isHtml = /^[a-z]/.test(node.tag);
    const prim = PRIMITIVE_MAP[node.tag];
    const propHint = Object.keys(node.props).length
      ? ` /* ${Object.entries(node.props).map(([k, v]) => `${k}=${v}`).join(', ')} */`
      : '';
    if (isHtml) {
      lines.push(`${pad}div() // <${node.tag}>${propHint}`);
    } else if (prim) {
      lines.push(`${pad}/* ${prim} (<${node.tag}>)${propHint} */ div()`);
    } else {
      lines.push(`${pad}/* <${node.tag}>${propHint} */ div()`);
    }
    for (const ref of node.cssRefs) {
      const fnName = 'apply_' + toSnakeCase(ref.className);
      const mod = ref.mod.modName;
      if (mod && genFnsByMod.has(mod) && genFnsByMod.get(mod).has(fnName)) {
        lines.push(`${pad}    .css(css::${mod}::${fnName}, theme)`);
      } else if (mod) {
        lines.push(`${pad}    // TODO(css): css::${mod}::${fnName} (missing or empty in css_generated.rs)`);
      } else {
        lines.push(`${pad}    // TODO(css): register ${ref.mod.rel} -> .${ref.className}`);
      }
    }
    if (node.flx) {
      lines.push(`${pad}    .flx(${JSON.stringify(node.flx)})`);
    }
    for (const ch of node.children) {
      if (ch.kind === 'text') {
        lines.push(`${pad}    .child(${JSON.stringify(ch.text)})`);
      } else if (ch.kind === 'element') {
        lines.push(`${pad}    .child(`);
        emitRustNode(ch, indent + 8, genFnsByMod, lines);
        lines.push(`${pad}    )`);
      } else {
        emitRustNode(ch, indent + 4, genFnsByMod, lines);
      }
    }
  }
}

function emitRustSkeleton(spec, genFnsByMod) {
  const lines = [];
  lines.push(`// AUTO-EXTRACTED GPUI LAYOUT SKELETON from ${spec.file}`);
  lines.push(`// Generated via TypeScript AST (tools/client/codegen_tsx.mjs)`);
  if (spec.cssModules.length) {
    lines.push('// CSS Modules:');
    for (const m of spec.cssModules) {
      lines.push(`//   - ${m.rel} -> ${m.modName ? `css::${m.modName}` : 'UNREGISTERED (add to codegen_css.py MODULES)'}`);
    }
  }
  const missingCss = spec.cssUsage.filter((u) => !u.fnExists);
  if (missingCss.length) {
    lines.push('// Missing/empty generated CSS functions:');
    for (const u of missingCss) {
      lines.push(`//   - ${u.cssFile} .${u.className} (${u.inCodegen ? 'empty/unsupported in codegen_css' : 'module not registered'})`);
    }
  }
  if (spec.icons.length) {
    lines.push(`// Icons: ${spec.icons.join(', ')}`);
  }
  lines.push('');
  for (const t of spec.trees) {
    lines.push(`// === ${t.role}: ${t.name} ===`);
    emitRustNode(t.tree, 0, genFnsByMod, lines);
    lines.push('');
  }
  return lines.join('\n');
}

function main() {
  const args = process.argv.slice(2);
  let format = 'rust';
  let target = null;
  for (let i = 0; i < args.length; i++) {
    if (args[i] === '--format' && args[i + 1]) {
      format = args[++i];
    } else if (!args[i].startsWith('-')) {
      target = args[i];
    }
  }
  if (!target) {
    console.error('Usage: node tools/client/codegen_tsx.mjs <path/to/Component.tsx> [--format rust|json]');
    process.exit(2);
  }
  let filePath = resolve(target);
  if (!existsSync(filePath)) filePath = resolve(APP_SRC, target);
  if (!existsSync(filePath)) filePath = resolve(REPO, target);
  if (!existsSync(filePath)) {
    console.error(`TSX file not found: ${target}`);
    process.exit(1);
  }

  const cssModulesMap = loadCssModulesMap();
  const genFnsByMod = loadGeneratedStyleFns();
  const spec = parseTsx(filePath, cssModulesMap, genFnsByMod);
  if (format === 'json') {
    console.log(JSON.stringify(spec, null, 2));
  } else {
    console.log(emitRustSkeleton(spec, genFnsByMod));
  }
}

main();
