# Clean-room MIT test fixture implementing sigrokdecode API v3 for JTAG.
import sigrokdecode as srd

TRANSITIONS = {
    "TEST-LOGIC-RESET": ("RUN-TEST/IDLE", "TEST-LOGIC-RESET"),
    "RUN-TEST/IDLE": ("RUN-TEST/IDLE", "SELECT-DR-SCAN"),
    "SELECT-DR-SCAN": ("CAPTURE-DR", "SELECT-IR-SCAN"),
    "CAPTURE-DR": ("SHIFT-DR", "EXIT1-DR"),
    "SHIFT-DR": ("SHIFT-DR", "EXIT1-DR"),
    "EXIT1-DR": ("PAUSE-DR", "UPDATE-DR"),
    "PAUSE-DR": ("PAUSE-DR", "EXIT2-DR"),
    "EXIT2-DR": ("SHIFT-DR", "UPDATE-DR"),
    "UPDATE-DR": ("RUN-TEST/IDLE", "SELECT-DR-SCAN"),
    "SELECT-IR-SCAN": ("CAPTURE-IR", "TEST-LOGIC-RESET"),
    "CAPTURE-IR": ("SHIFT-IR", "EXIT1-IR"),
    "SHIFT-IR": ("SHIFT-IR", "EXIT1-IR"),
    "EXIT1-IR": ("PAUSE-IR", "UPDATE-IR"),
    "PAUSE-IR": ("PAUSE-IR", "EXIT2-IR"),
    "EXIT2-IR": ("SHIFT-IR", "UPDATE-IR"),
    "UPDATE-IR": ("RUN-TEST/IDLE", "SELECT-DR-SCAN"),
}


class Decoder(srd.Decoder):
    api_version = 3
    id = "jtag"
    name = "JTAG"
    longname = "Joint Test Action Group (fixture)"
    desc = "IEEE 1149.1 TAP state machine (MIT test fixture)."
    license = "mit"
    inputs = ["logic"]
    outputs = ["jtag"]
    tags = ["Debug/trace"]
    channels = (
        {"id": "tdi", "name": "TDI", "desc": "Test data input"},
        {"id": "tdo", "name": "TDO", "desc": "Test data output"},
        {"id": "tck", "name": "TCK", "desc": "Test clock"},
        {"id": "tms", "name": "TMS", "desc": "Test mode select"},
    )
    annotations = (
        ("state", "TAP State"),
        ("tdi-data", "TDI Bitstring"),
        ("tdo-data", "TDO Bitstring"),
    )
    annotation_rows = (
        ("states", "States", (0,)),
        ("tdi", "TDI", (1,)),
        ("tdo", "TDO", (2,)),
    )

    def start(self):
        self.out_ann = self.register(srd.OUTPUT_ANN)
        self.out_python = self.register(srd.OUTPUT_PYTHON)

    def decode(self):
        state = "TEST-LOGIC-RESET"
        tdi_bits = []
        tdo_bits = []
        shift_ss = 0
        while True:
            tdi, tdo, _tck, tms = self.wait({2: "r"})
            prev = state
            if prev in ("SHIFT-IR", "SHIFT-DR"):
                if not tdi_bits:
                    shift_ss = self.samplenum
                tdi_bits.insert(0, str(tdi))
                tdo_bits.insert(0, str(tdo))
            state = TRANSITIONS[prev][tms & 1]
            if prev in ("SHIFT-IR", "SHIFT-DR") and state != prev and tdi_bits:
                prefix = "IR" if prev == "SHIFT-IR" else "DR"
                self.put(shift_ss, self.samplenum, self.out_ann, [1, [f"{prefix} TDI: {''.join(tdi_bits)}"]])
                self.put(shift_ss, self.samplenum, self.out_ann, [2, [f"{prefix} TDO: {''.join(tdo_bits)}"]])
                tdi_bits = []
                tdo_bits = []
            self.put(self.samplenum, self.samplenum, self.out_ann, [0, [state]])
            self.put(self.samplenum, self.samplenum, self.out_python, ["NEW STATE", state])
