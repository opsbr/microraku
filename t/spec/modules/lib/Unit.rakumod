# `unit class`: the class is the module; its exported subs are the module's.
unit class Unit;
has $.v = 1;
sub make-unit($v) is export { Unit.new(:$v) }
method twice { $!v * 2 }
