# Clean-room MIT test fixture implementing an intermediate I2C filter decoder (i2c -> i2c).
import sigrokdecode as srd


class Decoder(srd.Decoder):
    api_version = 3
    id = "i2cfilter"
    name = "I2C Filter"
    longname = "I2C Address Filter (fixture)"
    desc = "Passes through I2C frames matching a target 7-bit address (MIT test fixture)."
    license = "mit"
    inputs = ["i2c"]
    outputs = ["i2c"]
    tags = ["Util"]
    options = (
        {"id": "address", "desc": "Target 7-bit address (decimal)", "default": 80},
    )
    annotations = (
        ("passed", "Passed"),
    )
    annotation_rows = (
        ("passed-row", "Filtered", (0,)),
    )

    def start(self):
        self.out_ann = self.register(srd.OUTPUT_ANN)
        self.out_python = self.register(srd.OUTPUT_PYTHON)
        self.buf = []
        self.cur_addr = None

    def decode(self, ss, es, data):
        if not isinstance(data, (list, tuple)) or len(data) < 2:
            return
        cmd, val = data[0], data[1]
        if cmd in ("START", "START REPEAT"):
            self.buf = [(ss, es, [cmd, val])]
            self.cur_addr = None
        elif cmd in ("ADDRESS READ", "ADDRESS WRITE"):
            self.cur_addr = int(val)
            self.buf.append((ss, es, [cmd, val]))
        elif cmd == "STOP":
            self.buf.append((ss, es, [cmd, val]))
            if self.cur_addr == int(self.options.get("address", 80)):
                for s0, e0, pkt in self.buf:
                    self.put(s0, e0, self.out_python, pkt)
                self.put(self.buf[0][0], es, self.out_ann, [0, [f"Pass 0x{self.cur_addr:02X}"]])
            self.buf = []
            self.cur_addr = None
        else:
            self.buf.append((ss, es, [cmd, val]))
