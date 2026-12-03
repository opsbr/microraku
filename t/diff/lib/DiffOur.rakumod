# Fixture for t/diff/modules-our.raku.
unit module DiffOur;
say 'DiffOur mainline';
our $count is export = 0;
our sub visible() { 'visible' }
sub hit() is export { ++$count }
class Point is export {
    has $.x;
    has $.y;
    method gist { "Point($!x, $!y)" }
}
constant ORIGIN is export = 'origin';
module Nested {
    our sub inner() is export { 'inner' }
}
