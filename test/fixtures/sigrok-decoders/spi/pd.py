# Clean-room MIT test fixture implementing sigrokdecode API v3 for SPI.
import sigrokdecode as srd


class Decoder(srd.Decoder):
    api_version = 3
    id = "spi"
    name = "SPI"
    longname = "Serial Peripheral Interface (fixture)"
    desc = "Full-duplex synchronous serial bus (MIT test fixture)."
    license = "mit"
    inputs = ["logic"]
    outputs = ["spi"]
    tags = ["Embedded/industrial"]
    channels = (
        {"id": "clk", "name": "CLK", "desc": "Clock"},
    )
    optional_channels = (
        {"id": "miso", "name": "MISO", "desc": "Master in, slave out"},
        {"id": "mosi", "name": "MOSI", "desc": "Master out, slave in"},
        {"id": "cs", "name": "CS#", "desc": "Chip select"},
    )
    options = (
        {"id": "cs_polarity", "desc": "CS# polarity", "default": "active-low", "values": ("active-low", "active-high")},
        {"id": "cpol", "desc": "CPOL", "default": 0, "values": (0, 1)},
        {"id": "cpha", "desc": "CPHA", "default": 0, "values": (0, 1)},
        {"id": "wordsize", "desc": "Word size", "default": 8},
    )
    annotations = (
        ("miso-data", "MISO data"),
        ("mosi-data", "MOSI data"),
    )
    annotation_rows = (
        ("miso", "MISO data", (0,)),
        ("mosi", "MOSI data", (1,)),
    )

    def start(self):
        self.out_ann = self.register(srd.OUTPUT_ANN)
        self.out_python = self.register(srd.OUTPUT_PYTHON)

    def decode(self):
        if not self.has_channel(0):
            raise ValueError("CLK channel required.")
        have_miso = self.has_channel(1)
        have_mosi = self.has_channel(2)
        if not have_miso and not have_mosi:
            raise ValueError("Either MISO or MOSI (or both) required.")
        have_cs = self.has_channel(3)
        cs_active = 0 if self.options["cs_polarity"] == "active-low" else 1
        mode = (int(self.options["cpol"]) << 1) | int(self.options["cpha"])
        sample_on_high = mode in (0, 3)
        ws = int(self.options["wordsize"])

        conds = [{0: "e"}]
        if have_cs:
            conds.append({3: "e"})

        bitcount = 0
        mosi_val = 0
        miso_val = 0
        ss_word = 0

        clk, miso, mosi, cs = self.wait({})
        if have_cs:
            self.put(self.samplenum, self.samplenum, self.out_python, ["CS-CHANGE", None, cs])

        while True:
            clk, miso, mosi, cs = self.wait(conds)
            if have_cs and self.matched[1]:
                self.put(self.samplenum, self.samplenum, self.out_python, ["CS-CHANGE", 1 - cs, cs])
                bitcount = 0
                mosi_val = 0
                miso_val = 0
            if have_cs and cs != cs_active:
                continue
            if not self.matched[0]:
                continue
            if sample_on_high and clk == 0:
                continue
            if not sample_on_high and clk == 1:
                continue
            if bitcount == 0:
                ss_word = self.samplenum
            mosi_val = (mosi_val << 1) | (mosi & 1)
            miso_val = (miso_val << 1) | (miso & 1)
            bitcount += 1
            if bitcount == ws:
                if have_miso:
                    self.put(ss_word, self.samplenum, self.out_ann, [0, [f"{miso_val:02X}"]])
                if have_mosi:
                    self.put(ss_word, self.samplenum, self.out_ann, [1, [f"{mosi_val:02X}"]])
                self.put(
                    ss_word,
                    self.samplenum,
                    self.out_python,
                    ["DATA", mosi_val if have_mosi else None, miso_val if have_miso else None],
                )
                bitcount = 0
                mosi_val = 0
                miso_val = 0
