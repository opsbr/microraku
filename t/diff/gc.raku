# VM.request-garbage-collection: Rakudo's one GC method (ADR 0015 D5);
# MicroRaku's GC module is an extension, not compared here.
say VM.request-garbage-collection.raku;
say VM.request-garbage-collection === Nil;
my @a = (^100).map({ [$_] });
VM.request-garbage-collection;
say @a.elems, ' ', @a[99][0];
