# say/print/put/printf output and formatting through the console.
use Test;
plan 3;

# The tests below print; TAP tolerates extra non-TAP lines but we keep
# them recognisable.
print "# print ok\n";
put '# put ok';
say '# say ', 42;
printf("# printf %03d\n", 7);
pass 'printing did not die';
is (say '# say returns'), True, 'say returns True';
note 'note goes to stderr';
pass 'note did not die';
