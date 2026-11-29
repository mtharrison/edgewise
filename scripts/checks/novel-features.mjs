// Edgewise v0.5.0 opaque-box E2E verification for Novel Features (F1, F2, F3):
// node scripts/ui.mjs scripts/checks/novel-features.mjs
//
// Covers Tiers 1-4 across all 11 features of:
//   - F1: Capture Diff (Golden Reference, Alignment Anchors, Ghost Overlay, Myers Protocol Diff)
//   - F2: Timing Contracts (Declarative Rules, Auto-Suggest, Margin Stats & Quantization, Brackets)
//   - F3: Bus Pipeline Tracer (Multi-Hop Definition, Causal Stitching & Bottleneck, Causal Arcs)

import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { generateAllFixtures } from './novel_features/fixtures.mjs'
import { callEngine, removeDecoders, resetSettings, waitForAppReady } from './novel_features/helpers.mjs'
import { runF1DiffTests } from './novel_features/f1_diff.mjs'
import { runF2ContractsTests } from './novel_features/f2_contracts.mjs'
import { runF3PipelineTests } from './novel_features/f3_pipeline.mjs'
import { runTier4Workflows } from './novel_features/tier4_workflows.mjs'

export default async function ({ page, app, shot, rec }) {
  const fixtureDir = mkdtempSync(join(tmpdir(), 'edgewise-novel-e2e-'))
  try {
    await waitForAppReady(page)
    await callEngine(page, 'clearReference').catch(() => {})
    await resetSettings(page, app)

    const fixtures = generateAllFixtures(fixtureDir)
    const ctx = { page, app, shot, rec, fixtures }

    await runF1DiffTests(ctx)
    await runF2ContractsTests(ctx)
    await runF3PipelineTests(ctx)
    await runTier4Workflows(ctx)

    console.log('\nALL EDGEWISE v0.5.0 NOVEL FEATURES E2E CHECKS (TIERS 1-4) PASSED!')
  } finally {
    await removeDecoders(page).catch(() => {})
    await callEngine(page, 'clearReference').catch(() => {})
    await resetSettings(page, app).catch(() => {})
    rmSync(fixtureDir, { recursive: true, force: true })
  }
}
