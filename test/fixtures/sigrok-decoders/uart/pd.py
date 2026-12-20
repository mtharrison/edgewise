# Clean-room MIT test fixture implementing sigrokdecode API v3 for UART.
import math
import sigrokdecode as srd


class Decoder(srd.Decoder):
    api_version = 3
    id = "uart"
    name = "UART"
    longname = "Universal Asynchronous Receiver/Transmitter (fixture)"
    desc = "Asynchronous serial bus (MIT test fixture)."
    license = "mit"
    inputs = ["logic"]
    outputs = ["uart"]
    tags = ["Embedded/industrial"]
    optional_channels = (
        {"id": "rx", "name": "RX", "desc": "Receive line"},
        {"id": "tx", "name": "TX", "desc": "Transmit line"},
    )
    options = (
        {"id": "baudrate", "desc": "Baud rate", "default": 115200},
        {"id": "data_bits", "desc": "Data bits", "default": 8, "values": (5, 6, 7, 8, 9)},
        {"id": "format", "desc": "Data format", "default": "ascii", "values": ("ascii", "hex", "dec")},
    )
    annotations = (
        ("rx-data", "RX data"),
        ("tx-data", "TX data"),
        ("rx-warnings", "RX warnings"),
        ("tx-warnings", "TX warnings"),
    )
    annotation_rows = (
        ("rx", "RX", (0,)),
        ("rx-warnings", "RX warnings", (2,)),
        ("tx", "TX", (1,)),
        ("tx-warnings", "TX warnings", (3,)),
    )

    def __init__(self):
        self.samplerate = None

    def metadata(self, key, value):
        if key == srd.SRD_CONF_SAMPLERATE:
            self.samplerate = value

    def start(self):
        self.out_ann = self.register(srd.OUTPUT_ANN)
        self.out_python = self.register(srd.OUTPUT_PYTHON)

    def _fmt(self, val):
        fmt = self.options["format"]
        if fmt == "ascii":
            if 0x20 <= val <= 0x7E:
                return chr(val)
            return f"0x{val:02X}"
        if fmt == "dec":
            return str(val)
        return f"{val:02X}"

    def decode(self):
        if not self.samplerate:
            raise RuntimeError("Cannot decode without samplerate.")
        ch = 0 if self.has_channel(0) else (1 if self.has_channel(1) else None)
        if ch is None:
            raise ValueError("Need at least one of RX or TX pins.")
        bit_w = float(self.samplerate) / float(self.options["baudrate"])
        nbits = int(self.options["data_bits"])
        while True:
            self.wait({ch: "f"})
            frame_start = self.samplenum
            # Sample start bit center.
            target = math.ceil(frame_start + bit_w * 0.5)
            pins = self.wait({"skip": max(1, target - self.samplenum)})
            if pins[ch] != 0:
                continue
            val = 0
            for b in range(nbits):
                target = math.ceil(frame_start + bit_w * (1.5 + b))
                pins = self.wait({"skip": max(1, target - self.samplenum)})
                val |= (pins[ch] & 1) << b
            target = math.ceil(frame_start + bit_w * (1.5 + nbits))
            pins = self.wait({"skip": max(1, target - self.samplenum)})
            frame_end = math.ceil(frame_start + bit_w * (2.0 + nbits))
            if pins[ch] == 1:
                self.put(frame_start, frame_end, self.out_ann, [ch, [self._fmt(val)]])
                self.put(frame_start, frame_end, self.out_python, ["DATA", ch, (val, [])])
            else:
                self.put(frame_start, frame_end, self.out_ann, [ch + 2, ["Frame error"]])
