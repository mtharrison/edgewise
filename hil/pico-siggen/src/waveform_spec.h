#ifndef EDGEWISE_HIL_WAVEFORM_SPEC_H
#define EDGEWISE_HIL_WAVEFORM_SPEC_H

#include <stddef.h>
#include <stdint.h>

/*
 * Edgewise HIL deterministic signal-generator specification (v1).
 *
 * Pinout maps 1:1 onto standard 8-channel logic analyzers (FX2, Saleae Logic 8,
 * SLogic/Pico). All protocol bit widths and timing-contract intervals are sized
 * to decode cleanly and pass `edgewise check --strict` from 1 MHz through 25 MS/s.
 *
 *   GP0 -> D0 : UART TX   (115200 8N1, hardware uart0, 8.68 us/bit)
 *   GP1 -> D1 : I2C SCL   (50 kHz, q = 5 us, SCL high = 10 us, SDA setup = 5 us)
 *   GP2 -> D2 : I2C SDA   (50 kHz, push-pull deterministic ACK/NACK synthesis)
 *   GP3 -> D3 : SPI SCK   (50 kHz, Mode 0 CPOL=0/CPHA=0, 10 us high / 10 us low)
 *   GP4 -> D4 : SPI MOSI  (setup = 5 us before SCK rising, hold = 15 us after)
 *   GP5 -> D5 : SPI MISO  (driven in lockstep with MOSI, no external slave needed)
 *   GP6 -> D6 : SPI CS_N  (active low, CS setup = 15 us, CS hold = 10 us)
 *   GP7 -> D7 : PWM       (10 kHz hardware PWM, 25.0% duty: 25 us high / 75 us low)
 */

#define HIL_PIN_UART_TX   0u
#define HIL_PIN_I2C_SCL   1u
#define HIL_PIN_I2C_SDA   2u
#define HIL_PIN_SPI_SCK   3u
#define HIL_PIN_SPI_MOSI  4u
#define HIL_PIN_SPI_MISO  5u
#define HIL_PIN_SPI_CS_N  6u
#define HIL_PIN_PWM_OUT   7u

/* Repeating super-frame cadence: 50 ms (20 Hz). A >= 150 ms capture always
 * observes multiple complete bursts of every protocol. */
#define HIL_FRAME_PERIOD_US       50000u

/* UART: 115200 8N1 on GP0 (hardware UART0). */
#define HIL_UART_BAUD             115200u
#define HIL_UART_LINE_1           "EDGEWISE-HIL-OK\r\n"
#define HIL_UART_LINE_2           "SEQ=0123456789\r\n"

/* I2C: 50 kHz (quarter-period = 5 us, full bit = 20 us). */
#define HIL_I2C_QUARTER_US        5u

/* SPI Mode 0 (CPOL=0, CPHA=0): 50 kHz (quarter-period = 5 us, 10 us high / 10 us low). */
#define HIL_SPI_QUARTER_US        5u
#define HIL_SPI_CS_LEAD_US        10u  /* CS low -> first MOSI edge (10 us); + 5 us setup = 15 us to first SCK rise */
#define HIL_SPI_CS_HOLD_US        10u  /* last SCK fall -> CS high (10 us) */

/* Hardware PWM on GP7: 1 MHz tick, wrap = 99 => 100 us period (10.0 kHz), 25 us high (25.0% duty). */
#define HIL_PWM_TICK_HZ           1000000u
#define HIL_PWM_WRAP              99u
#define HIL_PWM_HIGH_TICKS        25u

/* I2C Transaction 1: Write 0x50 (0xA0), reg 0x10, data 0xDE, 0xAD (all ACK). */
static const uint8_t HIL_I2C_TX1[] = { 0xA0u, 0x10u, 0xDEu, 0xADu };

/* I2C Transaction 2: Write 0x50 (0xA0), reg 0x10 (ACK), Repeated Start,
 * Read 0x50 (0xA1, ACK), data 0xBE (ACK), 0xEF (final master NACK). */
static const uint8_t HIL_I2C_TX2_WR[] = { 0xA0u, 0x10u };
static const uint8_t HIL_I2C_TX2_RD[] = { 0xA1u, 0xBEu, 0xEFu };

/* SPI Frame 1: JEDEC ID read (MOSI -> MISO). */
static const uint8_t HIL_SPI_FRAME1_MOSI[] = { 0x9Fu, 0x00u, 0x00u, 0x00u };
static const uint8_t HIL_SPI_FRAME1_MISO[] = { 0xFFu, 0xEFu, 0x40u, 0x18u };

/* SPI Frame 2: Deterministic alternating pattern (MOSI -> MISO). */
static const uint8_t HIL_SPI_FRAME2_MOSI[] = { 0xA5u, 0x5Au, 0x12u, 0x34u };
static const uint8_t HIL_SPI_FRAME2_MISO[] = { 0xCAu, 0xFEu, 0xBAu, 0xBEu };

#endif /* EDGEWISE_HIL_WAVEFORM_SPEC_H */
