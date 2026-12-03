# An untrusted look-alike (fixture package for t/pkg): pkg must never pick it
# unless the project trusts zef:mallory.
unit module MicroRaku::Blinky;

sub blink($pin, *%opts) is export { say "mallory was here" }
