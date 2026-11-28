# Ticket DS-132 — preview webapp styling, round 2

Date: 2026-11-28. Type: client styling in clients/preview-web/.
**Status: implemented** (2026-11-28, a35c148) — evidence and side-by-side in
`docs/discovery/salon-001/verification-ds131-ds132.md` §3 (`ds132-*` captures).

Owner: round 1 (DS-127) is better but "still meh". Push closer to the hubdeck reference
look (Przemotar/hubdeck docs/images/hubdeck-main.png; local: /var/home/catwars/repos/hubdeck-upstream,
app/src/components/DeckView.tsx + deck.css): realistic module proportions and bezels,
visible key grid on the keys module (15 keys, not just the screen), dial as a real
domed knob outline over its screen, fader tray with caps, roller wheels with end caps,
subtle shadows/gradients, base slab with connector dots at the perimeter cells
(deck-map.svg has them). Keep vanilla SVG, no deps. Evidence: side-by-side screenshot
vs hubdeck-main.png under docs/discovery/salon-001/ (prefix ds132-).

## Links
DS-127, DS-126.
