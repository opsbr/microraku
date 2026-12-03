unit module Order::Base;
use Order::Log;
push @Order::Log::seen, 'Base';
our sub base() { 'base' }
