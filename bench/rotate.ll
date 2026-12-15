target triple = "x86_64-pc-linux-gnu"

@stdin = external global ptr
@stdout = external global ptr
@data = internal global [131072 x <4 x float>] zeroinitializer, align 64
declare i64 @fread(ptr, i64, i64, ptr)
declare i64 @fwrite(ptr, i64, i64, ptr)
declare i32 @fgetc(ptr)
declare i32 @ferror(ptr)
declare i32 @fflush(ptr)

define i32 @main() {
entry:
  %header = alloca [3 x i32], align 4
  %in = load ptr, ptr @stdin
  %read = call i64 @fread(ptr %header, i64 12, i64 1, ptr %in)
  %ok = icmp eq i64 %read, 1
  br i1 %ok, label %validate, label %bad

validate:
  %rounds = load i32, ptr %header
  %index = sub i32 %rounds, 1
  %valid = icmp ult i32 %index, 4096
  br i1 %valid, label %input, label %bad

input:
  %sp = getelementptr i32, ptr %header, i64 1
  %cp = getelementptr i32, ptr %header, i64 2
  %sin = load float, ptr %sp
  %cos = load float, ptr %cp
  %s = insertelement <8 x float> poison, float %sin, i32 0
  %neg = fneg float %sin
  %signs = insertelement <8 x float> %s, float %neg, i32 1
  %sv = shufflevector <8 x float> %signs, <8 x float> poison, <8 x i32> <i32 0,i32 1,i32 0,i32 1,i32 0,i32 1,i32 0,i32 1>
  %c = insertelement <8 x float> poison, float %cos, i32 0
  %cv = shufflevector <8 x float> %c, <8 x float> poison, <8 x i32> zeroinitializer
  %n = call i64 @fread(ptr @data, i64 2097152, i64 1, ptr %in)
  %last = call i32 @fgetc(ptr %in)
  %err = call i32 @ferror(ptr %in)
  %eof = icmp eq i32 %last, -1
  %full = icmp eq i64 %n, 1
  %clean = icmp eq i32 %err, 0
  %complete = and i1 %full, %eof
  %ready = and i1 %clean, %complete
  br i1 %ready, label %round, label %bad

round:
  %r = phi i32 [ 0, %input ], [ %next, %end ]
  br label %vertex

vertex:
  %i = phi i64 [ 0, %round ], [ %inc, %vertex ]
  %ptr = getelementptr <4 x float>, ptr @data, i64 %i
  %ptr2 = getelementptr <8 x float>, ptr %ptr, i64 1
  %a = load <8 x float>, ptr %ptr, align 32
  %b = load <8 x float>, ptr %ptr2, align 32
  %xz = shufflevector <8 x float> %a, <8 x float> %b, <8 x i32> <i32 0,i32 2,i32 8,i32 10,i32 4,i32 6,i32 12,i32 14>
  %yc = shufflevector <8 x float> %a, <8 x float> %b, <8 x i32> <i32 1,i32 3,i32 9,i32 11,i32 5,i32 7,i32 13,i32 15>
  %zx = shufflevector <8 x float> %xz, <8 x float> poison, <8 x i32> <i32 1,i32 0,i32 3,i32 2,i32 5,i32 4,i32 7,i32 6>
  %xc = fmul <8 x float> %cv, %xz
  %zs = fmul <8 x float> %sv, %zx
  %rot = fadd <8 x float> %xc, %zs
  %out1 = shufflevector <8 x float> %rot, <8 x float> %yc, <8 x i32> <i32 0,i32 8,i32 1,i32 9,i32 4,i32 12,i32 5,i32 13>
  %out2 = shufflevector <8 x float> %rot, <8 x float> %yc, <8 x i32> <i32 2,i32 10,i32 3,i32 11,i32 6,i32 14,i32 7,i32 15>
  store <8 x float> %out1, ptr %ptr, align 32
  store <8 x float> %out2, ptr %ptr2, align 32
  %inc = add nuw i64 %i, 4
  %done = icmp eq i64 %inc, 131072
  br i1 %done, label %end, label %vertex

end:
  %next = add nuw i32 %r, 1
  %stop = icmp eq i32 %next, %rounds
  br i1 %stop, label %output, label %round

output:
  %out = load ptr, ptr @stdout
  %written = call i64 @fwrite(ptr @data, i64 2097152, i64 1, ptr %out)
  %flush = call i32 @fflush(ptr %out)
  %success = icmp eq i64 %written, 1
  %result = select i1 %success, i32 %flush, i32 1
  ret i32 %result

bad:
  ret i32 1
}
