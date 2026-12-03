# Blinks the Pico 2's LED (GPIO 25) through the MicroRaku::Blinky package
# and says each step (fixture for the pkg tests and tools/run-hw).
#
#   cargo run -p xtask -- pkg-fixtures --out /tmp/reg
#   cp -r t/pkg/app /tmp/app && cd /tmp/app
#   MICRORAKU_PKG_INDEX=/tmp/reg/index.json MICRORAKU_PKG_MIRROR=/tmp/reg \
#       microraku pkg install
#   microraku main.raku
use MicroRaku::Blinky;

blink(25, :times(2), :ms(50));
say "done";
