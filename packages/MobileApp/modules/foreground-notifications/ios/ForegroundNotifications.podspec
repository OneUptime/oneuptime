Pod::Spec.new do |s|
  s.name           = 'ForegroundNotifications'
  s.version        = '1.0.0'
  s.summary        = 'Shows the notifications that arrive while OneUptime On-Call is open.'
  s.description    = 'Answers iOS at once, from the launch on, when it asks how to show a notification that arrives while the app is open, in place of the app\'s JavaScript.'
  s.license        = 'Apache-2.0'
  s.author         = 'OneUptime'
  s.homepage       = 'https://github.com/OneUptime/oneuptime'
  s.platforms      = {
    :ios => '16.4'
  }
  s.swift_version  = '5.9'
  s.source         = { git: 'https://github.com/OneUptime/oneuptime.git' }
  s.static_framework = true

  s.dependency 'ExpoModulesCore'
  s.dependency 'ExpoNotifications'

  s.source_files = 'Sources/**/*.swift'
  s.pod_target_xcconfig = {
    'DEFINES_MODULE' => 'YES',
    'SWIFT_COMPILATION_MODE' => 'wholemodule'
  }
end
