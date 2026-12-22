param([string]$Worker,[switch]$Prepare,[string[]]$Models=@('base','small','medium','large-v3-turbo'),[switch]$Warm)
$ErrorActionPreference='Stop'
$folder=Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'MeetingAssistant\Temp\Evaluation'
New-Item $folder -Type Directory -Force | Out-Null
$audio=Join-Path $folder 'synthetic.wav'
$reference='The team approved the revised budget on Monday. Please send the updated report before Friday. The database migration needs a backup. We have three open questions and twelve pending requests.'
if($Prepare){
 Add-Type -AssemblyName System.Speech
 $synth=New-Object System.Speech.Synthesis.SpeechSynthesizer
 try{
 $format=New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen,[System.Speech.AudioFormat.AudioChannel]::Mono)
 $synth.SetOutputToWaveFile($audio,$format)
 $synth.Speak($reference)
 }finally{$synth.Dispose()}
 'Generated local synthetic fixture'
 return
}
function Get-Wer([string]$observed){
 $a=($reference.ToLowerInvariant() -replace '[^a-z0-9 ]','').Trim() -split '\s+'
 $b=($observed.ToLowerInvariant() -replace '[^a-z0-9 ]','').Trim() -split '\s+'
 $row=0..$b.Length
 for($i=1;$i -le $a.Length;$i++){
 $prev=$row.Clone();$row[0]=$i
 for($j=1;$j -le $b.Length;$j++){
 $sub=$prev[$j-1]+[int]($a[$i-1] -ne $b[$j-1])
 $row[$j]=[math]::Min($sub,[math]::Min($prev[$j]+1,$row[$j-1]+1))
 }}
 [math]::Round($row[-1]*100/$a.Length,2)
}
$raw=[IO.File]::ReadAllBytes($audio)
$start=[Text.Encoding]::ASCII.GetString($raw).IndexOf('data')+8
$len=[BitConverter]::ToInt32($raw,$start-4)
if($start -lt 12 -or $len -gt 960000){throw 'Invalid evaluation fixture'}
$pcm=New-Object byte[] ($len*2)
for($i=0;$i -lt $len;$i+=2){$pcm[2*$i]=$raw[$start+$i];$pcm[2*$i+1]=$raw[$start+$i+1]}
foreach($id in $Models){
 if($id -notin 'base','small','medium','large-v3-turbo','large-v3-turbo-q5_0'){throw 'Unsupported evaluation model'}
 if(!(Test-Path (Join-Path $folder "ggml-$id.bin"))){Write-Output "Missing $id";continue}
 $p=[Diagnostics.Process]::new()
 $p.StartInfo.FileName=(Resolve-Path $Worker).Path
 $p.StartInfo.UseShellExecute=$false
 $p.StartInfo.CreateNoWindow=$true
 $p.StartInfo.RedirectStandardInput=$true
 $p.StartInfo.RedirectStandardOutput=$true
 $p.StartInfo.RedirectStandardError=$true
 $watch=[Diagnostics.Stopwatch]::StartNew()
 $null=$p.Start()
 $drain=$p.StandardError.ReadToEndAsync()
 $p.StandardInput.WriteLine((@{id=$id;models=$folder;language='en';threads=4}|ConvertTo-Json -Compress))
 $p.StandardInput.Flush()
 $pipe=$p.StandardInput.BaseStream
 $pipe.Write([BitConverter]::GetBytes([int]$pcm.Length),0,4);$pipe.Write($pcm,0,$pcm.Length);$pipe.Flush()
 $result=$p.StandardOutput.ReadLineAsync()
 $peak=0;$cpu=0
 while(!$result.IsCompleted -and !$p.HasExited){
  $p.Refresh();$peak=[Math]::Max([long]$peak,$p.PeakWorkingSet64);$cpu=$p.TotalProcessorTime.TotalSeconds
  Start-Sleep -Milliseconds 100
 }
 $elapsed=$watch.Elapsed.TotalSeconds
 if(!$result.Result){throw "Inference failed for $id"}
 $segments=$result.Result | ConvertFrom-Json
 $warmSeconds=$null
 if($Warm){
   $next=[Diagnostics.Stopwatch]::StartNew()
   $pipe.Write([BitConverter]::GetBytes([int]$pcm.Length),0,4);$pipe.Write($pcm,0,$pcm.Length);$pipe.Flush()
   $reply=$p.StandardOutput.ReadLine()
   $warmSeconds=[math]::Round($next.Elapsed.TotalSeconds,2)
   if(!$reply -or (($reply | ConvertFrom-Json)[0].ms -lt $len/32)){throw 'Warm pass failed'}
 }
 $pipe.Write([BitConverter]::GetBytes(0),0,4);$pipe.Flush();$p.WaitForExit()
 if($p.ExitCode){throw "Failed $id"}
 $backend=if($drain.Result -match 'using Vulkan[0-9]+ backend'){$Matches[0]}else{'CPU or unconfirmed'}
 [pscustomobject]@{model=$id;backend=$backend;seconds=[math]::Round($elapsed,2);warmSeconds=$warmSeconds;audioSeconds=[math]::Round($len/32000,2);wer=Get-Wer ($segments.text -join ' ');peakMiB=[math]::Round($peak/1MB);cpuPercent=[math]::Round(100*$cpu/$elapsed/[Environment]::ProcessorCount,1);silentChannelLines=@($segments | Where-Object source -eq 1).Count} | ConvertTo-Json -Compress
}
