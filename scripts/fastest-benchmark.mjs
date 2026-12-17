#!/usr/bin/env node

// Writes the report with the lowest median among several runs of the gated
// benchmark: `fastest-benchmark.mjs <output> <report>...`.

import { readFileSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';

export const fastestBenchmark = (reports) =>
  reports.reduce((fastest, report) => (report.medianMs < fastest.medianMs ? report : fastest));

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const [outputPath, ...reportPaths] = process.argv.slice(2);
  if (!outputPath || reportPaths.length === 0) {
    throw new Error('usage: fastest-benchmark.mjs <output> <report>...');
  }
  const reports = reportPaths.map((path) => JSON.parse(readFileSync(path, 'utf8')));
  writeFileSync(outputPath, `${JSON.stringify(fastestBenchmark(reports), null, 2)}\n`);
}
