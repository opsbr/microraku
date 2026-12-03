unit module DiffOrder::Left;
use DiffOrder::Base;
say 'Left mainline';
sub left() is export { DiffOrder::Base::base() ~ '-left' }
