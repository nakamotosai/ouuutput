# 仅合成内置测试句到新目录，不用麦克风/扬声器，不读取历史语音。
param([Parameter(Mandatory=$true)][string]$OutDir)
$ErrorActionPreference='Stop'
Add-Type -AssemblyName System.Speech
$voices=@('Microsoft Huihui Desktop','Microsoft Kangkang','Microsoft Yaoyao')
$cases=@(
'明天下午三点一起开会',
'今天价格上涨了百分之三点五',
'帮我把这个 bug 修一下',
'这个项目的 API 已经更新了',
'请打开 Windows 的设置',
'在 GitHub 上看一下这个项目',
'我们用 Python 写一个测试',
'把这份报告导出成 PDF 文件',
'今天晚上一起打个 video call',
'如果 network error 就再试一次',
'我明天要用 Excel 做一张新的表格',
'请帮我检查这个 product 的 design 然后发给项目组'
)
New-Item -Path $OutDir -ItemType Directory -ErrorAction Stop |Out-Null
$fmt=[System.Speech.AudioFormat.SpeechAudioFormatInfo]::new(16000,[System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen,[System.Speech.AudioFormat.AudioChannel]::Mono)
$rows=@()
foreach($voice in $voices) {
  $s=[System.Speech.Synthesis.SpeechSynthesizer]::new()
  try {
    $s.SelectVoice($voice)
    foreach($phrase in $cases) {
      $file=('u{0:D2}.wav' -f ($rows.Count+1))
      $s.SetOutputToWaveFile((Join-Path $OutDir $file),$fmt)
      $s.Speak($phrase)
      $s.SetOutputToNull()
      $rows+=@{ref=$phrase;voice=$voice;file=$file}
    }
  } finally {$s.Dispose()}
}
[IO.File]::WriteAllText((Join-Path $OutDir 'index.json'),($rows|ConvertTo-Json -Depth 3),[Text.UTF8Encoding]::new($false))
Write-Output "synthesized $($rows.Count) artificial phrases"
