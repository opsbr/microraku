# Fixture for t/diff/modules-tags.raku.
unit module DiffTags;
sub plain() is export { 'plain' }
sub tagged() is export(:extra) { 'tagged' }
sub two() is export(:extra, :DEFAULT) { 'two' }
sub must() is export(:MANDATORY) { 'must' }
sub other() is export(:other) { 'other' }
