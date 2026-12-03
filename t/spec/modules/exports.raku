# Modules (ADR 0013): `use` of a module from the project's lib/
# (t/spec/modules/lib, found from this file's directory), export tags,
# `our` names, exported classes, constants, variables, enums, multis,
# operators and `is rw` subs.
use Test;
use Shapes::Basics;

plan 33;

is hello('you'), 'hello you', 'an exported sub';
is ours(), 'ours', 'an exported our sub';
is Shapes::Basics::ours(), 'ours', 'an our sub, qualified';
is Shapes::Basics::qualified-only(), 'qualified', 'an our sub that is not exported';
is always(), 'always', ':MANDATORY is imported by a plain use';
is both(), 'both', 'a sub with :DEFAULT and another tag';
{
    use Shapes::Basics :debug;
    is debug-info(), 'debug', 'use M :debug imports the tagged sub';
}

is ANSWER + 1, 43, 'an exported constant';
is answer + 1, 44, 'a lowercase exported constant is a term';
is %LIMITS<high>, 9, 'an exported %-constant';
is Point.new(x => 1, y => 2).sum, 3, 'an exported class';
is Shapes::Basics::Point.^name, 'Shapes::Basics::Point', 'a class of a module is named after it';
is Hidden.name, 'Shapes::Basics::Hidden', 'a `my class` too';
is Green.Int, 1, 'enum values are exported';
is Colour::Blue.Int, 2, 'an imported enum qualifies its values (Colour::Blue)';
is Shapes::Basics::Colour::Green.Int, 1, 'so does the module (fully qualified)';

is bump(), 1, 'a sub that changes an exported variable';
is $counter, 1, 'the exported variable sees it';
is $Shapes::Basics::counter, 1, 'so does its qualified name';
$counter = 10;
is $Shapes::Basics::counter, 10, 'they are one container';
is bump(), 11, 'the module sees an assignment through the alias';

hello('a'); hello('b');
is calls(), 3, 'private state lives in the module';

my ($p, $q) = (1, 2);
swap($p, $q);
is "$p $q", '2 1', 'an exported sub with is rw parameters gets the containers';

is describe(5), 'Int 5', 'an exported multi (Int candidate)';
is describe('x'), 'Str x', 'an exported multi (Str candidate)';

is (2 +++ 3) ~ '!', '2+++3!', 'an exported operator';
is 1 +++ 2 ~ 3, '1+++23', 'with the precedence it was declared with (tighter than ~)';

is deep(), 'deep', 'is export in a nested package exports to the module';
is Shapes::Basics::Inner::deep(), 'deep', 'the nested package is qualified by the module';

{
    use Shapes::Basics :ALL;
    is debug-info(), 'debug', ':ALL imports every export';
}
{
    use Shapes::Basics ();
    is always(), 'always', 'use M () imports only MANDATORY';
}
sub uses-hello { hello('sub') }
is uses-hello(), 'hello sub', 'imports are visible in nested subs';
is &hello.name, 'hello', 'the imported sub keeps its name';
