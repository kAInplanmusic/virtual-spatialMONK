/**
 * Erzeugt assets/layouts.json aus dem Raumplaner von audioMONASTRY (SSOT).
 * Hier wird KEINE eigene Geometrie gerechnet.
 *
 *   npx --prefix <audioMONASTRY> tsx tools/generate-layouts.mts <audioMONASTRY> [--check]
 */
import { readFileSync, writeFileSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const app = process.argv[2];
if (!app) throw new Error('Pfad zu audioMONASTRY fehlt');
const load = (p: string) => import(pathToFileURL(resolve(app, p)).href);
const { roomMonitorPlan } = await load('src/core/spatial/v2/roomMonitorPlan.ts');
const { DEFAULT_ROOM_SETUP } = await load('src/core/spatial/v2/roomSetup.ts');
const { SPATIAL_CLUB_COUNTS } = await load('src/core/spatial/v2/clubPlanner.ts');

const layouts = SPATIAL_CLUB_COUNTS.map((satellites: number) => {
  const p = roomMonitorPlan({ ...DEFAULT_ROOM_SETUP, satellites, subs: 0 });
  if (!p) throw new Error(`Kein Raumplan für ${satellites}`);
  return {
    channels: satellites,
    widthM: p.plan.room.widthM, depthM: p.plan.room.depthM, listener: p.plan.listenerM,
    speakers: p.plan.satellites.map((s: { id: string; positionM: { x: number; y: number } }) =>
      ({ id: s.id, x: s.positionM.x, y: s.positionM.y })),
  };
});
const text = JSON.stringify({ source: 'audioMONASTRY: roomMonitorPlan(DEFAULT_ROOM_SETUP)', layouts }, null, 1) + '\n';
const out = resolve(dirname(fileURLToPath(import.meta.url)), '../assets/layouts.json');
if (process.argv.includes('--check')) {
  if (readFileSync(out, 'utf8') !== text) { console.error('layouts.json weicht vom SSOT ab'); process.exit(1); }
  console.log('layouts.json entspricht dem SSOT');
} else { writeFileSync(out, text); console.log(`${layouts.length} Räume geschrieben`); }
