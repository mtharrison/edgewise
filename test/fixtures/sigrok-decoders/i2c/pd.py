# Clean-room MIT test fixture implementing sigrokdecode API v3 for I2C.
import sigrokdecode as srd


class Decoder(srd.Decoder):
    api_version = 3
    id = "i2c"
    name = "I2C"
    longname = "Inter-Integrated Circuit (fixture)"
    desc = "Two-wire synchronous serial bus (MIT test fixture)."
    license = "mit"
    inputs = ["logic"]
    outputs = ["i2c"]
    tags = ["Embedded/industrial"]
    channels = (
        {"id": "scl", "name": "SCL", "desc": "Serial clock"},
        {"id": "sda", "name": "SDA", "desc": "Serial data"},
    )
    options = (
        {
            "id": "address_format",
            "desc": "Address format",
            "default": "shifted",
            "values": ("shifted", "unshifted"),
        },
    )
    annotations = (
        ("start", "Start"),
        ("repeat-start", "Repeat Start"),
        ("stop", "Stop"),
        ("ack", "ACK"),
        ("nack", "NACK"),
        ("address-read", "Address Read"),
        ("address-write", "Address Write"),
        ("data-read", "Data Read"),
        ("data-write", "Data Write"),
    )
    annotation_rows = (
        ("addr-data", "Address/Data", (0, 1, 2, 3, 4, 5, 6, 7, 8)),
    )

    def __init__(self):
        self.reset()

    def reset(self):
        self.state = "FIND_START"
        self.is_repeat = False
        self.is_read = False
        self.bitcount = 0
        self.byte = 0
        self.ss_byte = 0

    def start(self):
        self.out_ann = self.register(srd.OUTPUT_ANN)
        self.out_python = self.register(srd.OUTPUT_PYTHON)

    def _emit_start(self):
        cmd = "START REPEAT" if self.is_repeat else "START"
        idx = 1 if self.is_repeat else 0
        label = "Repeat Start" if self.is_repeat else "Start"
        self.put(self.samplenum, self.samplenum, self.out_ann, [idx, [label, "Sr" if self.is_repeat else "S"]])
        self.put(self.samplenum, self.samplenum, self.out_python, [cmd, None])
        self.is_repeat = True
        self.state = "ADDR"
        self.bitcount = 0
        self.byte = 0

    def _emit_stop(self):
        self.put(self.samplenum, self.samplenum, self.out_ann, [2, ["Stop", "P"]])
        self.put(self.samplenum, self.samplenum, self.out_python, ["STOP", None])
        self.is_repeat = False
        self.state = "FIND_START"

    def _push_bit(self, sda):
        if self.bitcount == 0:
            self.ss_byte = self.samplenum
        self.byte = (self.byte << 1) | sda
        self.bitcount += 1
        if self.bitcount == 8:
            if self.state == "ADDR":
                self.is_read = bool(self.byte & 1)
                addr = (self.byte >> 1) if self.options["address_format"] == "shifted" else self.byte
                if self.is_read:
                    self.put(self.ss_byte, self.samplenum, self.out_ann, [5, [f"Address read: {addr:02X}"]])
                    self.put(self.ss_byte, self.samplenum, self.out_python, ["ADDRESS READ", self.byte >> 1])
                else:
                    self.put(self.ss_byte, self.samplenum, self.out_ann, [6, [f"Address write: {addr:02X}"]])
                    self.put(self.ss_byte, self.samplenum, self.out_python, ["ADDRESS WRITE", self.byte >> 1])
            else:
                if self.is_read:
                    self.put(self.ss_byte, self.samplenum, self.out_ann, [7, [f"Data read: {self.byte:02X}"]])
                    self.put(self.ss_byte, self.samplenum, self.out_python, ["DATA READ", self.byte])
                else:
                    self.put(self.ss_byte, self.samplenum, self.out_ann, [8, [f"Data write: {self.byte:02X}"]])
                    self.put(self.ss_byte, self.samplenum, self.out_python, ["DATA WRITE", self.byte])
            self.bitcount = 0
            self.byte = 0
            self.state = "ACK"

    def decode(self):
        while True:
            if self.state == "FIND_START":
                self.wait({0: "h", 1: "f"})
                self._emit_start()
            elif self.state == "ADDR":
                _, sda = self.wait({0: "r"})
                self._push_bit(sda)
            elif self.state == "ACK":
                _, sda = self.wait({0: "r"})
                if sda == 0:
                    self.put(self.samplenum, self.samplenum, self.out_ann, [3, ["ACK", "A"]])
                    self.put(self.samplenum, self.samplenum, self.out_python, ["ACK", None])
                else:
                    self.put(self.samplenum, self.samplenum, self.out_ann, [4, ["NACK", "N"]])
                    self.put(self.samplenum, self.samplenum, self.out_python, ["NACK", None])
                self.state = "DATA"
            else:
                _, sda = self.wait([{0: "r"}, {0: "h", 1: "f"}, {0: "h", 1: "r"}])
                if self.matched[0]:
                    self._push_bit(sda)
                elif self.matched[1]:
                    self._emit_start()
                elif self.matched[2]:
                    self._emit_stop()
