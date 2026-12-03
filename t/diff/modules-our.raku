# `our` names reachable qualified, an exported variable is one container,
# exported classes and constants, `need` + `import`, nested exports.
use lib 't/diff/lib';
use DiffOur;
say DiffOur::visible();
say hit(), ' ', hit();
say $count, ' ', $DiffOur::count;
$count = 10;
say $DiffOur::count;
$DiffOur::count = 20;
say $count;
say Point.new(x => 1, y => 2);
say DiffOur::Point.^name;
say ORIGIN;
say inner();
say DiffOur::Nested::inner();
{
    need DiffOur;
    import DiffOur;
    say hit();
}
