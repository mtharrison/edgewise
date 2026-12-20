/*
 * Edgewise Hardware-in-the-Loop (HIL) Deterministic Signal Generator
 * Target: Raspberry Pi Pico (RP2040) or Pico 2 (RP2350) with Pico C SDK.
 *
 * Emits a crystal-timed repeating 50 ms super-frame across GP0..GP7 containing
 * UART (115200 8N1), I2C (50 kHz), SPI Mode 0 (100 kHz), and continuous
 * hardware PWM (10 kHz, 25.0% duty) with calibrated timing-contract intervals.
 *
 * No external pull-up resistors or I2C/SPI slave devices are required because
 * every channel is driven push-pull at 3.3 V CMOS logic levels.
 */

#include "waveform_spec.h"

#include <stdbool.h>
#include <stdint.h>
#include <string.h>

#include "hardware/clocks.h"
#include "hardware/gpio.h"
#include "hardware/pwm.h"
#include "hardware/uart.h"
#include "pico/stdlib.h"

/* ---- GPIO helpers ---- */

static void init_output_pin(uint pin, bool initial_level) {
    gpio_init(pin);
    gpio_put(pin, initial_level);
    gpio_set_dir(pin, GPIO_OUT);
}

/* ---- Hardware UART0 on GP0 ---- */

static void init_uart_channel(void) {
    uart_init(uart0, HIL_UART_BAUD);
    gpio_set_function(HIL_PIN_UART_TX, GPIO_FUNC_UART);
    uart_set_format(uart0, 8, 1, UART_PARITY_NONE);
    uart_set_fifo_enabled(uart0, true);
}

static void emit_uart_string(const char *msg) {
    uart_write_blocking(uart0, (const uint8_t *)msg, strlen(msg));
    uart_tx_wait_blocking(uart0);
}

/* ---- Hardware PWM on GP7 (10.0 kHz, 25.0% duty cycle) ---- */

static void init_pwm_channel(void) {
    gpio_set_function(HIL_PIN_PWM_OUT, GPIO_FUNC_PWM);
    uint slice = pwm_gpio_to_slice_num(HIL_PIN_PWM_OUT);
    uint chan = pwm_gpio_to_channel(HIL_PIN_PWM_OUT);

    /* Derive an exact 1 MHz PWM tick on both RP2040 (125 MHz) and RP2350 (150 MHz). */
    float clkdiv = (float)clock_get_hz(clk_sys) / (float)HIL_PWM_TICK_HZ;
    pwm_config cfg = pwm_get_default_config();
    pwm_config_set_clkdiv(&cfg, clkdiv);
    pwm_config_set_wrap(&cfg, HIL_PWM_WRAP);
    pwm_init(slice, &cfg, false);
    pwm_set_chan_level(slice, chan, HIL_PWM_HIGH_TICKS);
    pwm_set_enabled(slice, true);
}

/* ---- Deterministic 50 kHz I2C synthesis on GP1 (SCL) & GP2 (SDA) ---- */

static void i2c_emit_start(bool repeated) {
    if (repeated) {
        gpio_put(HIL_PIN_I2C_SDA, 1);
        busy_wait_us(HIL_I2C_QUARTER_US);
        gpio_put(HIL_PIN_I2C_SCL, 1);
        busy_wait_us(HIL_I2C_QUARTER_US);
    } else {
        gpio_put(HIL_PIN_I2C_SDA, 1);
        gpio_put(HIL_PIN_I2C_SCL, 1);
        busy_wait_us(HIL_I2C_QUARTER_US);
    }
    /* START / Sr: SDA falls while SCL is high. */
    gpio_put(HIL_PIN_I2C_SDA, 0);
    busy_wait_us(HIL_I2C_QUARTER_US);
    gpio_put(HIL_PIN_I2C_SCL, 0);
    busy_wait_us(HIL_I2C_QUARTER_US);
}

static void i2c_emit_bit(bool level) {
    /* SDA transitions only while SCL is low, with exact 5 us setup and 5 us hold. */
    gpio_put(HIL_PIN_I2C_SDA, level ? 1 : 0);
    busy_wait_us(HIL_I2C_QUARTER_US);
    gpio_put(HIL_PIN_I2C_SCL, 1);
    busy_wait_us(HIL_I2C_QUARTER_US * 2u);
    gpio_put(HIL_PIN_I2C_SCL, 0);
    busy_wait_us(HIL_I2C_QUARTER_US);
}

static void i2c_emit_byte(uint8_t byte, bool nack) {
    for (int bit = 7; bit >= 0; --bit) {
        i2c_emit_bit(((byte >> bit) & 1u) != 0u);
    }
    /* 9th clock: ACK = SDA low (0), NACK = SDA high (1). */
    i2c_emit_bit(nack);
}

static void i2c_emit_stop(void) {
    gpio_put(HIL_PIN_I2C_SDA, 0);
    busy_wait_us(HIL_I2C_QUARTER_US);
    gpio_put(HIL_PIN_I2C_SCL, 1);
    busy_wait_us(HIL_I2C_QUARTER_US);
    /* STOP: SDA rises while SCL is high. */
    gpio_put(HIL_PIN_I2C_SDA, 1);
    busy_wait_us(HIL_I2C_QUARTER_US * 2u);
}

static void emit_i2c_transactions(void) {
    /* Transaction 1: Write 0x50 [0x10, 0xDE, 0xAD], all ACKed. */
    i2c_emit_start(false);
    for (size_t i = 0; i < sizeof(HIL_I2C_TX1); ++i) {
        i2c_emit_byte(HIL_I2C_TX1[i], false);
    }
    i2c_emit_stop();

    busy_wait_us(1500u);

    /* Transaction 2: Write 0x50 [0x10] -> Sr -> Read 0x50 [0xBE, 0xEF] (NACK final). */
    i2c_emit_start(false);
    for (size_t i = 0; i < sizeof(HIL_I2C_TX2_WR); ++i) {
        i2c_emit_byte(HIL_I2C_TX2_WR[i], false);
    }
    i2c_emit_start(true);
    for (size_t i = 0; i < sizeof(HIL_I2C_TX2_RD); ++i) {
        bool is_last = (i + 1u == sizeof(HIL_I2C_TX2_RD));
        i2c_emit_byte(HIL_I2C_TX2_RD[i], is_last);
    }
    i2c_emit_stop();
}

/* ---- Deterministic 50 kHz SPI Mode 0 synthesis on GP3..GP6 ---- */

static void spi_emit_frame(const uint8_t *mosi, const uint8_t *miso, size_t len) {
    /* Assert CS_N low while SCK=0 and data lines remain idle low. */
    gpio_put(HIL_PIN_SPI_SCK, 0);
    gpio_put(HIL_PIN_SPI_MOSI, 0);
    gpio_put(HIL_PIN_SPI_MISO, 0);
    gpio_put(HIL_PIN_SPI_CS_N, 0);
    busy_wait_us(HIL_SPI_CS_LEAD_US);

    for (size_t i = 0; i < len; ++i) {
        uint8_t tx = mosi[i];
        uint8_t rx = miso[i];
        for (int bit = 7; bit >= 0; --bit) {
            gpio_put(HIL_PIN_SPI_MOSI, ((tx >> bit) & 1u) != 0u);
            gpio_put(HIL_PIN_SPI_MISO, ((rx >> bit) & 1u) != 0u);
            busy_wait_us(HIL_SPI_QUARTER_US);      /* 5 us data setup before SCK rising */
            gpio_put(HIL_PIN_SPI_SCK, 1);
            busy_wait_us(HIL_SPI_QUARTER_US * 2u); /* 10 us SCK high (50% duty) */
            gpio_put(HIL_PIN_SPI_SCK, 0);
            busy_wait_us(HIL_SPI_QUARTER_US);      /* 5 us hold after SCK falling */
        }
    }

    /* Hold CS_N low for HIL_SPI_CS_HOLD_US after final SCK falling edge, keeping
     * MOSI/MISO steady until after CS_N deasserts so no trailing edge occurs inside CS. */
    busy_wait_us(HIL_SPI_CS_HOLD_US - HIL_SPI_QUARTER_US);
    gpio_put(HIL_PIN_SPI_CS_N, 1);
    busy_wait_us(HIL_SPI_QUARTER_US);
    gpio_put(HIL_PIN_SPI_MOSI, 0);
    gpio_put(HIL_PIN_SPI_MISO, 0);
}

static void emit_spi_frames(void) {
    spi_emit_frame(HIL_SPI_FRAME1_MOSI, HIL_SPI_FRAME1_MISO, sizeof(HIL_SPI_FRAME1_MOSI));
    busy_wait_us(1500u);
    spi_emit_frame(HIL_SPI_FRAME2_MOSI, HIL_SPI_FRAME2_MISO, sizeof(HIL_SPI_FRAME2_MOSI));
}

int main(void) {
    /* Initialize discrete outputs in their protocol idle levels first. */
    init_output_pin(HIL_PIN_I2C_SCL, true);
    init_output_pin(HIL_PIN_I2C_SDA, true);
    init_output_pin(HIL_PIN_SPI_SCK, false);
    init_output_pin(HIL_PIN_SPI_MOSI, false);
    init_output_pin(HIL_PIN_SPI_MISO, false);
    init_output_pin(HIL_PIN_SPI_CS_N, true);

#ifdef PICO_DEFAULT_LED_PIN
    init_output_pin(PICO_DEFAULT_LED_PIN, false);
#endif

    init_uart_channel();
    init_pwm_channel();

    absolute_time_t frame_start = get_absolute_time();
    uint32_t frame_count = 0u;

    while (true) {
        /* 1. First UART line (~2 ms into frame). */
        sleep_until(delayed_by_us(frame_start, 2000u));
        emit_uart_string(HIL_UART_LINE_1);

        /* 2. I2C write + repeated-start read (~6 ms into frame). */
        sleep_until(delayed_by_us(frame_start, 6000u));
        emit_i2c_transactions();

        /* 3. Two SPI Mode-0 full-duplex frames (~14 ms into frame). */
        sleep_until(delayed_by_us(frame_start, 14000u));
        emit_spi_frames();

        /* 4. Second UART line (~24 ms into frame). */
        sleep_until(delayed_by_us(frame_start, 24000u));
        emit_uart_string(HIL_UART_LINE_2);

#ifdef PICO_DEFAULT_LED_PIN
        /* 1 Hz bench heartbeat LED (toggles every 10 frames = 500 ms). */
        if ((frame_count % 10u) == 0u) {
            gpio_put(PICO_DEFAULT_LED_PIN, ((frame_count / 10u) & 1u) != 0u);
        }
#endif

        frame_count++;
        frame_start = delayed_by_us(frame_start, HIL_FRAME_PERIOD_US);
        sleep_until(frame_start);
    }

    return 0;
}
