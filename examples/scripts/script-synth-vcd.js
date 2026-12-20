// Example Edgewise user-triggered script (API v1): Synthesize a 2-channel VCD capture
const lines = [
  '$timescale 1us $end',
  '$scope module synth $end',
  '$var wire 1 ! clk $end',
  '$var wire 1 " data $end',
  '$upscope $end',
  '$enddefinitions $end',
  '#0',
  '0!',
  '0"'
]

for (let t = 5; t <= 100; t += 5) {
  const clk = (t / 5) % 2 === 1 ? 1 : 0
  const data = (t / 10) % 2 === 1 ? 1 : 0
  lines.push(`#${t}`)
  lines.push(`${clk}!`)
  if (t % 10 === 0) lines.push(`${data}"`)
}

const vcd = lines.join('\n') + '\n'
synthesizeVcd(vcd)
console.log('Synthesized 2-channel VCD test capture (100 µs).')
