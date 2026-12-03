# Export tags (ADR 0013): DEFAULT, custom tags, MANDATORY, :ALL, `()` and
# positional arguments (which import only MANDATORY without sub EXPORT).
use lib 't/diff/lib';
{
    use DiffTags;
    say plain(), ' ', two(), ' ', must();
}
{
    use DiffTags :extra;
    say tagged(), ' ', two(), ' ', must();
}
{
    use DiffTags :extra, :other;
    say tagged(), ' ', other();
}
{
    use DiffTags :ALL;
    say plain(), ' ', tagged(), ' ', other(), ' ', must();
}
{
    use DiffTags ();
    say must();
}
{
    use DiffTags <plain>;
    say must();
}
