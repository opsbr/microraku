unit module DiffOrder::Right;
need DiffOrder::Base;
need DiffOrder::Log;
say 'Right mainline';
sub right() is export { DiffOrder::Base::base() ~ '-right' }
