# repr('MMIO') against registers an event script maps (hal-fake's `map`
# verb): read-only, read-write and write-only registers, int32 views and
# hardware that changes a register at a later time. Host only: QEMU's
# event scripts carry no MMIO stimuli (t/qemu/spec-list.txt).
use Test;
plan 14;

class Dev is repr('MMIO') is address(0x4000_0000) {
    has uint32 $.status;              # 0x0, read-only
    has uint32 $.data   is rw;        # 0x4
    has uint32 $.cmd    is rw;        # 0x8, write-only
    has int32  $.signed is rw;        # 0xC, read as int32
}

# The same register declared writable: the HAL, not the class, decides.
class DevW is repr('MMIO') is address(0x4000_0000) { has uint32 $.status is rw }

# The script maps the registers at 0 s: let virtual time start.
sleep 0.001;
is Dev.status, 7, 'a read-only register';
throws-like { DevW.status = 1 }, X::MMIO,
    message => 'Cannot write DevW.status at 0x40000000: this board does not allow writing this register',
    'writing it is denied';
is Dev.data, 0xDEAD_BEEF, 'a value above 2**31 (a boxed Int)';
Dev.data = 0x1234_5678;
is Dev.data, 0x1234_5678, 'written and read back';
Dev.data = -1;
is Dev.data, 4294967295, 'a negative value is written as its 32 bits';
Dev.cmd = 5;
throws-like { Dev.cmd }, X::MMIO,
    message => 'Cannot read Dev.cmd at 0x40000008: this board does not allow reading this register',
    'reading a write-only register is denied';
is Dev.signed, -1, 'an int32 register sign-extends';
is (Dev.signed = 0xFFFF_FFFE), -2, 'its write gives the int32 value';
my $dev = Dev.new;
is $dev.signed, -2, 'through an instance';
sleep 1.5;
is Dev.status, 9, 'the hardware changed the register at 1 s';
my $sum = 0;
$sum += Dev.data +& 0xFF for ^4;
is $sum, 4 * 0xFF, 'masking keeps polling results small';
is Dev.^attributes, ('$address',), 'the only attribute is $!address';
# The internal native that makes a class MMIO refuses anything but a class
# being declared: a builtin would get an `.address` reading a slot its
# values do not have.
throws-like { __mmio-class(Int, 0) }, Exception,
    message => 'internal error: __mmio-class needs a class being declared',
    '__mmio-class refuses a builtin class';
throws-like { __mmio-class(Dev, 0) }, Exception, 'and an MMIO class';
