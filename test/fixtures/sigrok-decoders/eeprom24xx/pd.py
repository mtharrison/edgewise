# Clean-room MIT test fixture implementing sigrokdecode API v3 stacked on I2C.
import sigrokdecode as srd


class Decoder(srd.Decoder):
    api_version = 3
    id = "eeprom24xx"
    name = "24xx EEPROM"
    longname = "I2C 24xx EEPROM (fixture)"
    desc = "Stacked decoder parsing 24xx I2C EEPROM reads/writes (MIT test fixture)."
    license = "mit"
    inputs = ["i2c"]
    outputs = ["eeprom24xx"]
    tags = ["Memory"]
    options = (
        {"id": "address", "desc": "I2C slave address (hex)", "default": "0x50"},
    )
    annotations = (
        ("ops", "Operations"),
        ("warnings", "Warnings"),
    )
    annotation_rows = (
        ("ops-row", "Operations", (0,)),
        ("warn-row", "Warnings", (1,)),
    )

    def start(self):
        self.out_ann = self.register(srd.OUTPUT_ANN)
        self.out_python = self.register(srd.OUTPUT_PYTHON)
        self.in_tx = False
        self.matched_addr = False
        self.ss_tx = 0
        self.bytes_seen = []
        self.is_read = False

    def _target_addr(self):
        raw = str(self.options.get("address", "0x50")).strip()
        try:
            return int(raw, 16) if raw.lower().startswith("0x") else int(raw, 16)
        except Exception:
            return 0x50

    def decode(self, ss, es, data):
        if not isinstance(data, (list, tuple)) or len(data) < 2:
            return
        cmd, databyte = data[0], data[1]

        if cmd in ("START", "START REPEAT"):
            self.in_tx = True
            self.matched_addr = False
            self.ss_tx = ss
            self.bytes_seen = []
            self.is_read = False
        elif cmd in ("ADDRESS WRITE", "ADDRESS READ") and self.in_tx:
            if int(databyte) == self._target_addr():
                self.matched_addr = True
                self.is_read = cmd == "ADDRESS READ"
                op = "Read" if self.is_read else "Write"
                self.put(ss, es, self.out_ann, [0, [f"EEPROM {op} @ {int(databyte):02X}"]])
        elif cmd in ("DATA WRITE", "DATA READ") and self.matched_addr:
            self.bytes_seen.append(int(databyte))
            kind = "Data read" if cmd == "DATA READ" else "Data write"
            self.put(ss, es, self.out_ann, [0, [f"{kind}: {int(databyte):02X}"]])
        elif cmd == "NACK" and self.matched_addr:
            self.put(ss, es, self.out_ann, [1, ["NACK"]])
        elif cmd == "STOP":
            if self.matched_addr and self.bytes_seen:
                op = "READ" if self.is_read else "WRITE"
                payload = " ".join(f"{b:02X}" for b in self.bytes_seen)
                self.put(self.ss_tx, es, self.out_ann, [0, [f"{op} [{payload}]"]])
                self.put(self.ss_tx, es, self.out_python, [op, self.bytes_seen[:]])
            self.in_tx = False
            self.matched_addr = False
            self.bytes_seen = []
