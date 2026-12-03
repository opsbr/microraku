# Several packages in one file, each inside the module's name.
class Multi::Error is Exception { method message { 'multi error' } }
role Multi::Named { method named { 'named ' ~ self.^name } }
class Multi does Multi::Named { }
