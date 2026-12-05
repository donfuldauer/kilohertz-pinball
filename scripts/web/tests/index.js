// #178 KP-084: entry point for `node --test scripts/web/tests/` (Node 22 resolves a directory
// argument to this file). Loads every `*.test.cjs` suite in this directory (AC7, REQ-WEB-010).
'use strict';
const fs = require('node:fs');
const path = require('node:path');
for (const f of fs.readdirSync(__dirname).filter((n) => n.endsWith('.test.cjs')).sort()) {
  require(path.join(__dirname, f));
}
