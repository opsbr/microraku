# Blinks the board's LED (`'LED'`: GPIO 25 on a Pico 2) through the
# MicroRaku::Blinky package and says each step (fixture for the pkg tests
# and tools/run-hw).
#
#   cargo run -p xtask -- pkg-fixtures --out /tmp/reg
#   cp -r t/pkg/app /tmp/app && cd /tmp/app
#   MICRORAKU_PKG_INDEX=/tmp/reg/index.json MICRORAKU_PKG_MIRROR=/tmp/reg \
#       microraku pkg install
#   microraku main.raku
use MicroRaku::Blinky;

blink('LED', :times(2), :ms(50));
say "done";
