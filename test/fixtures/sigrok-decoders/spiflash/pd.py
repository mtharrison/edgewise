# Clean-room MIT test fixture implementing sigrokdecode API v3 stacked on SPI.
import sigrokdecode as srd


class Decoder(srd.Decoder):
    api_version = 3
    id = "spiflash"
    name = "SPI Flash"
    longname = "SPI Flash (fixture)"
    desc = "Stacked decoder parsing SPI flash commands (MIT test fixture)."
    license = "mit"
    inputs = ["spi"]
    outputs = ["spiflash"]
    tags = ["Memory"]
    options = (
        {"id": "format", "desc": "Command format", "default": "name", "values": ("name", "hex")},
    )
    annotations = (
        ("cmds", "Commands"),
        ("data", "Data"),
    )
    annotation_rows = (
        ("cmds-row", "Commands", (0, 1)),
    )

    CMD_NAMES = {
        0x03: "READ",
        0x05: "RDSR",
        0x06: "WREN",
        0x9F: "RDID",
        0xA5: "CUSTOM_A5",
    }

    def start(self):
        self.out_ann = self.register(srd.OUTPUT_ANN)
        self.out_python = self.register(srd.OUTPUT_PYTHON)
        self.first_byte = True

    def decode(self, ss, es, data):
        if not isinstance(data, (list, tuple)) or len(data) < 3:
            return
        ptype, mosi, miso = data[0], data[1], data[2]
        if ptype == "CS-CHANGE":
            self.first_byte = True
            return
        if ptype != "DATA":
            return
        if mosi is None:
            return
        val = int(mosi)
        if self.first_byte:
            self.first_byte = False
            if self.options.get("format", "name") == "name" and val in self.CMD_NAMES:
                label = f"CMD: {self.CMD_NAMES[val]}"
            else:
                label = f"CMD: {val:02X}"
            self.put(ss, es, self.out_ann, [0, [label]])
            self.put(ss, es, self.out_python, ["CMD", val])
        else:
            miso_str = f" / MISO {int(miso):02X}" if miso is not None else ""
            self.put(ss, es, self.out_ann, [1, [f"DATA {val:02X}{miso_str}"]])
