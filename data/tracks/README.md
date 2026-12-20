# Track data

Centreline data in this folder comes from OpenStreetMap, pulled through the
Overpass API.

**© OpenStreetMap contributors** — licensed under the Open Database License
(ODbL) 1.0: <https://opendatacommons.org/licenses/odbl/1-0/>.

This folder is a derivative database of OpenStreetMap data and is kept separate
from the game code (MIT OR Apache-2.0). Keep the attribution and ODbL terms
with any copy or redistribution of these files. Official Formula 1 / FIA maps
and satellite imagery were not used.

## Drafts

`drafts/{monza,suzuka,cota,monaco,buddh}.json` are draft centreline packs
(`130r.track-draft/1`) written by the developer-only importer
`crates/one30r-track-import`. They hold the closed centreline in local metres,
projection, start/finish point, provenance and OSM element IDs. Widths,
elevation, sectors, grid, pit lane, zones, kerbs, racing line and scenery are
still hand-authored before production; see
`docs/spikes/03a-track-import-report.md` for Monza, Suzuka and COTA and
`docs/spikes/03b-track-import-report.md` for Monaco and Buddh.

Regenerate from the repository root:

```sh
cargo run -p one30r-track-import
```
