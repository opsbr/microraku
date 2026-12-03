# A module file without a package declarator: its exports belong to the
# name it is used as.
sub plain() is export { 'plain' }
constant PLAIN-VALUE is export = 7;
