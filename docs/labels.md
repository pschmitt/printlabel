# Labels

Labels are rendered for 12 mm tape: 128 print dots across the tape, 180 dpi.
The label's height runs across the tape and its width along it. Images are
dithered (Floyd-Steinberg) to black and white.

## Text

```sh
printlabel 'USB HUB'
printlabel --invert 'USB HUB'      # white on black
printlabel --count 3 'USB HUB'     # three copies
printlabel --font-size 6 'USB HUB' # 6 mm font instead of as big as fits
```

Without `--font-size`, the text is as big as fits on 12 mm tape (about 12 mm,
less for text with descenders or brackets). `--font-size MM` sets the font's
em size instead; anything larger than the default runs off 12 mm tape, and
more than about 15 mm does not fit the print head at all.

## Cable flags

A cable label is wrapped around the cable: the icon and text are printed on
both ends, with a wrap zone between them marked by ticks.

```sh
printlabel --cable --icon usb 'USB HUB'
printlabel --cable --icon mi --wrap 20 --font-size 7 MP4
```

| Option | Default | |
| --- | --- | --- |
| `--icon` | `usb` | `usb`, `network`, `power`, `mi` or `none` |
| `--wrap MM` | 16 | Length of the wrap zone; 16 mm fits USB cables |
| `--font-size MM` | 8 | Font size (em) |

## QR codes

```sh
printlabel --qr https://example.com            # the code alone
printlabel --qr https://example.com test1234   # with text on its right
printlabel --qr https://example.com --black    # for black tape
printlabel --qr https://example.com --font-size 5 test1234
```

The text next to the code is as big as fits beside it (at most about 2.8 mm),
or `--font-size MM`, which must not be taller than the code.

`--qr-size PX` (or `PRINTLABEL_QR_SIZE`) sets the code size; 64 px is the safe
size for 12 mm tape. `--scale 0.8` or `--scale 80%` shrinks it.

## Images

```sh
printlabel --image label.png --preview
printlabel --image raster.png --raw
```

An image is at most 128 px high. `--raw` sends a 128 px wide image as is, one
pixel row per raster line, without dithering.

## Fonts

All labels use DejaVu Sans (cable labels DejaVu Sans Condensed Bold) unless
`--font` or `PRINTLABEL_FONT` names another font, as a file or a fontconfig
pattern:

```sh
printlabel --font ~/fonts/Inter.ttf 'NAS'
printlabel --font 'Fira Sans:bold' 'NAS'
printlabel fonts mono                    # installed families matching "mono"
```

A family that is not installed is an error rather than a silent fallback.

## Preview and output

`--preview` shows the label in the terminal (kitty graphics, sixel, iTerm or
half blocks) and asks before printing. `-o FILE` saves the label as a PNG and
prints nothing.
