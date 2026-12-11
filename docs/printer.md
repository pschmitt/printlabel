# Printer

printlabel talks to Brother P-touch Cube printers (tested with the PT-P300BT)
over Bluetooth RFCOMM channel 1.

## Pairing and discovery

Pair the printer once:

```sh
bluetoothctl pair XX:XX:XX:XX:XX:XX
bluetoothctl trust XX:XX:XX:XX:XX:XX
```

Without `--printer` (or `PRINTLABEL_PRINTER`), printlabel uses the Brother
printer BlueZ knows. It connects directly first and only scans, trusts and
connects through `bluetoothctl` when that fails. It wakes a sleeping printer,
not a powered-off one.

`printlabel status` shows the model, the tape and any errors.

## Protocol

Labels are sent as PTCBP raster data: one raster line of 128 dots per label
column, PackBits compressed, after an initialize, raster mode, print
parameters and margin commands. The printer answers with a 32-byte status
after each page.

Protocol notes and the original encoder:

- <https://gist.github.com/Ircama/bd53c77c98ecd3d7db340c0398b22d8a>
- <https://gist.github.com/64ae743825e42f2bb8ec79cea7ad2057.git>
