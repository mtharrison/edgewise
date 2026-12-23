import { readFileSync } from 'node:fs'
import { join } from 'node:path'
import { describe, expect, it } from 'vitest'

const root = join(__dirname, '../..')
const read = (path: string) => readFileSync(join(root, path), 'utf8')
const devices = 'crates/logic-core/src/devices'

/** Value of a `const NAME: ... = <value>;` in a Rust source file. */
function rustConst(source: string, name: string): string {
  const m = source.match(new RegExp(`const ${name}: [^=]+= ([^;]+);`))
  if (!m) throw new Error(`${name} not found`)
  return m[1]
}
const hex = (text: string) => [...text.matchAll(/0x([0-9a-f]{4})/g)].map((m) => m[1])

describe('Linux udev rules', () => {
  const rules = read('build/linux/60-edgewise.rules')
  const [, afterUsb] = rules.split('LABEL="edgewise_usb"')
  const [usb, tty] = afterUsb.split('LABEL="edgewise_tty"')
  const ids = (text: string) =>
    [...text.matchAll(/idVendor\}=="([0-9a-f]{4})", ATTRS?\{idProduct\}=="([0-9a-f]{4})", TAG\+="uaccess"/g)]
      .map((m) => `${m[1]}:${m[2]}`)
      .sort()

  it('grants access to every natively driven USB analyzer', () => {
    const fx2 = [...read(`${devices}/fx2lafw.rs`).matchAll(/vid: 0x([0-9a-f]{4}), pid: 0x([0-9a-f]{4}), name/g)].map(
      (m) => `${m[1]}:${m[2]}`
    )
    expect(fx2.length).toBeGreaterThan(0)
    const saleae = read(`${devices}/saleae.rs`)
    const slogic = read(`${devices}/slogic.rs`)
    const [sipeed] = hex(rustConst(slogic, 'VID_SIPEED'))
    const expected = [
      ...fx2,
      `${hex(rustConst(saleae, 'VID_SALEAE'))[0]}:${hex(rustConst(saleae, 'PID_LOGIC_8'))[0]}`,
      ...['PID_COMBO8', 'PID_COMBO8_OLD', 'PID_16U3'].map((pid) => `${sipeed}:${hex(rustConst(slogic, pid))[0]}`)
    ]
    expect(ids(usb)).toEqual(expected.sort())
  })

  it('grants access to every Pico serial port the drivers probe', () => {
    const pico = read(`${devices}/pico/mod.rs`)
    const [rpi] = hex(rustConst(pico, 'VID_RASPBERRY_PI'))
    const expected = [
      `${hex(rustConst(pico, 'VID_GUSMANB'))[0]}:${hex(rustConst(pico, 'PID_GUSMANB'))[0]}`,
      ...hex(rustConst(pico, 'PICO_CDC_PIDS')).map((pid) => `${rpi}:${pid}`)
    ]
    expect(ids(tty)).toEqual(expected.sort())
  })

  it('ships in the .deb, ahead of the rule that applies uaccess', () => {
    const target = read('electron-builder.yml').match(/build\/linux\/60-edgewise\.rules=\/usr\/lib\/udev\/rules\.d\/(\d+)-/)
    expect(Number(target?.[1])).toBeLessThan(73)
  })

  it('reloads udev rules in deb.afterInstall and bundles the rules file for AppImage setup', () => {
    const yml = read('electron-builder.yml')
    expect(yml).toMatch(/afterInstall:\s*build\/linux\/after-install\.sh/)
    expect(yml).toMatch(/from:\s*build\/linux[\s\S]*to:\s*linux[\s\S]*60-edgewise\.rules/)

    const postinst = read('build/linux/after-install.sh').trim()
    expect(postinst.startsWith('#!/bin/sh')).toBe(true)
    expect(postinst).toContain('udevadm control --reload-rules')
    expect(postinst).toContain('udevadm trigger')
  })
})
