unit module Order::Left;
use Order::Log;
use Order::Base;
push @Order::Log::seen, 'Left';
sub left() is export { Order::Base::base() ~ '-left' }
