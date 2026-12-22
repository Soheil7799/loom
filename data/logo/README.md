# loom's logo

- **The mark:** a fox whose body is an l, its tail curling through the l's foot.
  `agile-l-dark.svg` / `agile-l-light.svg` (for dark and light backgrounds), and
  `agile-l-small-*.svg` with thicker lines for 16 to 32 px (the favicon uses it).
- **The wordmark:** "loom" in one line, the fox's head as the l, its tail at the end of the m.
  `wordmark-dark.svg` / `wordmark-light.svg`. For headers, the README and the sidebar;
  below about 90 px wide (40 px tall), use the mark instead.
- **The app icon** is `../dev.shirvani.Loom.svg` (the mark on a navy tile). At 16 to 32 px it is
  `../dev.shirvani.Loom-small.svg` (the thick-lined mark, larger on the tile), installed as the PNGs
  in `../icons/app/`.

**The PNGs** (`agile-l-small-*.png`, `wordmark-small-*.png`) are the SVGs rendered by librsvg, for the
window (GPUI draws an SVG image at its own size, then shrinks it unfiltered). After editing an SVG, render
its PNG again:

```sh
for m in dark light; do
  rsvg-convert -w 48 -h 48 agile-l-small-$m.svg -o agile-l-small-$m.png  # the GPUI strip's mark (24 px, at 2x)
  rsvg-convert -w 340 wordmark-$m.svg -o wordmark-small-$m.png  # the GPUI About's wordmark (170 px, at 2x)
done
for s in 16 24 32; do rsvg-convert -w $s -h $s ../dev.shirvani.Loom-small.svg -o ../icons/app/$s.png; done
```

Colours are loom's palette, Nocturne: glacier blue `#c4e8ff` to `#4aa8ef` on dark,
`#3a9be0` to `#004f87` on light; gold `#ffe08a` to `#f5a524` (amber `#f9c440` to `#e48a00`
on light); navy tile `#132a44` to `#0a1729`.
