# Clean-room MIT test fixture for verifying preemptive cancellation and error handling.
import time
import sigrokdecode as srd


class Decoder(srd.Decoder):
    api_version = 3
    id = "slow_test"
    name = "Slow Test"
    longname = "Cancellation & Error Test Decoder"
    desc = "Delays or raises on demand to verify worker cancellation & isolation."
    license = "mit"
    inputs = ["logic"]
    outputs = ["slow_test"]
    tags = ["Testing"]
    channels = (
        {"id": "sig", "name": "SIG", "desc": "Input signal"},
    )
    options = (
        {"id": "delay_ms", "desc": "Delay (ms)", "default": 0},
        {"id": "fail_msg", "desc": "Force error message", "default": ""},
    )
    annotations = (
        ("edge", "Edge"),
    )
    annotation_rows = (
        ("edges", "Edges", (0,)),
    )

    def start(self):
        self.out_ann = self.register(srd.OUTPUT_ANN)

    def decode(self):
        fail_msg = str(self.options.get("fail_msg", "") or "")
        if fail_msg:
            raise RuntimeError(fail_msg)
        delay_ms = int(self.options.get("delay_ms", 0))
        if delay_ms > 0:
            time.sleep(delay_ms / 1000.0)
        while True:
            self.wait({0: "r"})
            self.put(self.samplenum, self.samplenum + 1, self.out_ann, [0, [f"Rise@{self.samplenum}"]])
